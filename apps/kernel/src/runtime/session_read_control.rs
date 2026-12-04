use crate::durable_state::agent_lifecycle::AgentWork;
use crate::error::DaemonError;
use crate::local::{
    GetRoomEnvironmentEventsRequest, GetRoomEnvironmentResourceInventoryRequest,
    GetRoomEnvironmentStateRequest, GetSessionStateRequest, ListAgentsRequest,
    ListFinishedRoomWorkRequest, ListRoomEnvironmentActionHistoryRequest, ListSessionsRequest,
    LocalDaemonRequest, LocalDaemonResponse, ResolveSessionRequest,
};
use crate::runtime::projection::{ProviderRunProjectionStore, SessionStateProjectionStore};
use crate::runtime::provider_launch_executor::ProviderLaunchPendingTracker;
use crate::runtime::session_projection_refresh::redact_agent_activity_for_session;
use crate::runtime::state::KernelRuntimeState;
use crate::runtime::workflow_projection::{projected_resolve_workflow, projected_workflow_id};
use crate::session::{EnvironmentError, RuntimeSession};

fn ensure_projected_workflow_metaagent_scope(
    workflow_metaagent_id: Option<&str>,
    caller_metaagent_id: Option<&str>,
    reference: &str,
    operation: &'static str,
) -> Result<(), DaemonError> {
    let Some(caller_metaagent_id) = caller_metaagent_id else {
        return Ok(());
    };
    if workflow_metaagent_id == Some(caller_metaagent_id) {
        Ok(())
    } else {
        Err(DaemonError::LocalTransport {
            operation,
            message: format!(
                "workflow `{reference}` is not controlled by metaagent `{caller_metaagent_id}`"
            ),
        })
    }
}

pub(crate) fn projected_session_state_response(
    runtime_state: &KernelRuntimeState,
    session_projection: &SessionStateProjectionStore,
    request: &GetSessionStateRequest,
    caller_user_id: &str,
) -> Result<LocalDaemonResponse, DaemonError> {
    // The label is read before the session, so a state is never older than its revision.
    let agent_activity_revision = session_projection.change_sequence();
    let session = runtime_state.session_for_state_read(&request.session_id)?;
    let caller_user_id =
        &runtime_state.room_member_user_id_in(session.owner_user_id(), caller_user_id);
    if !session.has_member(caller_user_id) {
        return Err(DaemonError::SessionAccessDenied {
            session_id: session.id().to_string(),
            user_id: caller_user_id.to_string(),
        });
    }
    let agent_activity =
        runtime_state.agent_activity_for_session_with_unread(&session, Some(caller_user_id));
    let room_workflows = crate::runtime::projection::RoomWorkflowInventory::project_with_history(
        &session,
        caller_user_id,
        Some(runtime_state.durable_state_store()),
    )?;
    let mut redacted_session = session.redacted_for_user_with_workflow_history(
        caller_user_id,
        runtime_state.durable_state_store(),
    )?;
    let mut projected_agents = redacted_session.agents().to_vec();
    crate::runtime::projection::apply_runtime_activity_to_agents(
        &mut projected_agents,
        &agent_activity,
    );
    redacted_session.set_agents(projected_agents);
    Ok(LocalDaemonResponse::SessionState {
        room_workflows,
        agent_activity: redact_agent_activity_for_session(
            agent_activity,
            &redacted_session,
            caller_user_id,
        ),
        agent_activity_revision,
        processes: runtime_state.room_agent_processes(&redacted_session),
        jobs: runtime_state
            .session_jobs(redacted_session.id())
            .into_iter()
            .filter(|job| {
                redacted_session
                    .agents()
                    .iter()
                    .any(|a| a.id() == job.agent_id)
            })
            .collect(),
        session: redacted_session,
    })
}

pub(crate) fn projected_resolve_session_response(
    runtime_state: &KernelRuntimeState,
    session_projection: &SessionStateProjectionStore,
    request: &ResolveSessionRequest,
    caller_user_id: &str,
) -> Option<Result<LocalDaemonResponse, DaemonError>> {
    if let Some(session) = session_projection
        .resolve_session_ref(&request.session_ref, request.workspace_id.as_deref())
    {
        return Some(redacted_session_resolved_response(
            runtime_state,
            session,
            caller_user_id,
        ));
    }
    if let Some(result) = session_projection.resolve_session_ref_id_from_warmed_list(
        &request.session_ref,
        request.workspace_id.as_deref(),
    ) {
        let session_id = match result {
            Ok(session_id) => session_id,
            Err(error) => return Some(Err(error)),
        };
        let session = match session_projection.get(&session_id) {
            Some(session) => session,
            None => {
                return Some(Err(DaemonError::SessionNotFound { session_id }));
            }
        };
        return Some(redacted_session_resolved_response(
            runtime_state,
            session,
            caller_user_id,
        ));
    }
    None
}

pub(crate) async fn projected_list_sessions_response(
    runtime_state: &KernelRuntimeState,
    session_projection: &SessionStateProjectionStore,
    caller_user_id: &str,
) -> Result<LocalDaemonResponse, DaemonError> {
    if let Some(sessions) = session_projection.list() {
        let sessions = sessions
            .into_iter()
            .filter(|session| runtime_state.is_room_member(session, caller_user_id))
            .map(|session| {
                let member_user_id =
                    runtime_state.room_member_user_id_in(session.owner_user_id(), caller_user_id);
                session.redacted_for_user_with_workflow_history(
                    &member_user_id,
                    runtime_state.durable_state_store(),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(LocalDaemonResponse::SessionsListed { sessions });
    }
    let sessions: Vec<_> = runtime_state
        .list_session_snapshots()
        .into_iter()
        .filter(|session| runtime_state.is_room_member(session, caller_user_id))
        .collect();
    session_projection.update_list(sessions.clone());
    Ok(LocalDaemonResponse::SessionsListed {
        sessions: sessions
            .into_iter()
            .map(|session| {
                let member_user_id =
                    runtime_state.room_member_user_id_in(session.owner_user_id(), caller_user_id);
                session.redacted_for_user_with_workflow_history(
                    &member_user_id,
                    runtime_state.durable_state_store(),
                )
            })
            .collect::<Result<Vec<_>, _>>()?,
    })
}

pub(crate) async fn projected_session_read_response(
    runtime_state: &KernelRuntimeState,
    session_projection: &SessionStateProjectionStore,
    provider_run_projection: &ProviderRunProjectionStore,
    provider_launch_pending: &ProviderLaunchPendingTracker,
    request: &LocalDaemonRequest,
    caller_user_id: &str,
) -> Option<Result<LocalDaemonResponse, DaemonError>> {
    if let LocalDaemonRequest::GetMachineRoomResources(request) = request {
        let runtime_state = runtime_state.clone();
        let caller = caller_user_id.to_owned();
        let session_id = request.session_id.clone();
        return Some(
            tokio::task::spawn_blocking(move || {
                machine_room_resources_response(&runtime_state, &caller, &session_id)
            })
            .await
            .unwrap_or_else(|error| {
                Err(DaemonError::LocalTransport {
                    operation: "read Machine Room resources",
                    message: error.to_string(),
                })
            }),
        );
    }
    if let LocalDaemonRequest::ListFinishedRoomWork(request) = request {
        let runtime_state = runtime_state.clone();
        let caller = caller_user_id.to_owned();
        let request = request.clone();
        return Some(
            tokio::task::spawn_blocking(move || {
                finished_room_work_response(&runtime_state, &caller, request)
            })
            .await
            .unwrap_or_else(|error| {
                Err(DaemonError::LocalTransport {
                    operation: "list finished Room work",
                    message: error.to_string(),
                })
            }),
        );
    }
    if let LocalDaemonRequest::GetSessionState(request) = request {
        if !provider_launch_pending
            .has_unsettled_launch(
                &request.session_id,
                session_projection,
                provider_run_projection,
            )
            .await
        {
            // A state read while the Room has not changed since an identical one
            // started answers with that one.
            let key = format!(
                "session state {} {caller_user_id} {}",
                session_projection.change_sequence(),
                request.session_id
            );
            return Some(
                runtime_state
                    .read_once(key, || {
                        // The build reads the durable store and the process table: it
                        // runs off the async workers that carry the relay link.
                        let (runtime_state, session_projection, request, caller_user_id) = (
                            runtime_state.clone(),
                            session_projection.clone(),
                            request.clone(),
                            caller_user_id.to_string(),
                        );
                        async move {
                            tokio::task::spawn_blocking(move || {
                                projected_session_state_response(
                                    &runtime_state,
                                    &session_projection,
                                    &request,
                                    &caller_user_id,
                                )
                            })
                            .await
                            .map_err(|error| {
                                DaemonError::LocalTransport {
                                    operation: "read session state",
                                    message: error.to_string(),
                                }
                            })?
                        }
                    })
                    .await,
            );
        }
    }
    if let LocalDaemonRequest::ResolveSession(request) = request {
        if let Some(response) = projected_resolve_session_response(
            runtime_state,
            session_projection,
            request,
            caller_user_id,
        ) {
            return Some(response);
        }
    }
    if matches!(request, LocalDaemonRequest::ListSessions(_)) {
        return Some(
            projected_list_sessions_response(runtime_state, session_projection, caller_user_id)
                .await,
        );
    }
    None
}

fn finished_room_work_response(
    runtime_state: &KernelRuntimeState,
    caller: &str,
    request: ListFinishedRoomWorkRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let room = runtime_state.session_with_agents(&request.session_id)?;
    let caller = runtime_state.room_member_user_id_in(room.owner_user_id(), caller);
    if !room.has_member(&caller) {
        return Err(DaemonError::SessionAccessDenied {
            session_id: request.session_id,
            user_id: caller,
        });
    }
    let visible_agents = room
        .agents()
        .iter()
        .filter(|agent| {
            agent.is_room_agent()
                && room.can_view_tree_agent_owned_by(&caller, agent.owner_user_id())
        })
        .map(|agent| agent.id())
        .collect::<Vec<_>>();
    let (tasks, next_before) = runtime_state.durable_state_store().finished_room_tasks(
        room.id(),
        &visible_agents,
        request.before,
    )?;
    let work = tasks.into_iter().map(AgentWork).collect();
    Ok(LocalDaemonResponse::FinishedRoomWork { work, next_before })
}

fn machine_room_resources_response(
    runtime_state: &KernelRuntimeState,
    caller: &str,
    session_id: &str,
) -> Result<LocalDaemonResponse, DaemonError> {
    use crate::runtime::process_resources::SessionProcessOwner;
    let room = runtime_state.session_with_agents(session_id)?;
    let caller = runtime_state.room_member_user_id_in(room.owner_user_id(), caller);
    if !room.has_member(&caller) {
        return Err(DaemonError::SessionAccessDenied {
            session_id: session_id.into(),
            user_id: caller,
        });
    }
    let can_view = |owner: &SessionProcessOwner| match owner {
        SessionProcessOwner::Terminal(_) => true,
        SessionProcessOwner::Agent(id) => room.agents().iter().any(|agent| {
            agent.id() == id && room.can_view_tree_agent_owned_by(&caller, agent.owner_user_id())
        }),
    };
    let mut processes = runtime_state.session_processes(session_id);
    processes.retain(|row| can_view(&row.owner));
    let mut disk_usage = runtime_state.session_disk_usage(session_id);
    disk_usage.retain(|row| row.owner.as_ref().is_none_or(can_view));
    Ok(LocalDaemonResponse::MachineRoomResources {
        processes,
        disk_usage,
    })
}

pub(crate) fn projected_session_inspection_response(
    runtime_state: &KernelRuntimeState,
    session_projection: &SessionStateProjectionStore,
    request: &LocalDaemonRequest,
    caller_user_id: &str,
    caller_metaagent_id: Option<&str>,
) -> Option<Result<LocalDaemonResponse, DaemonError>> {
    match request {
        LocalDaemonRequest::ListAgents(request) => {
            let session =
                match projected_session_or_absence(session_projection, &request.session_id)? {
                    Ok(session) => session,
                    Err(error) => return Some(Err(error)),
                };
            let activity = runtime_state.agent_activity_status_for_session(&session);
            let session = session.redacted_for_user(caller_user_id);
            let mut agents: Vec<_> = session
                .agents()
                .iter()
                .filter(|agent| !agent.archived())
                .cloned()
                .collect();
            crate::runtime::projection::apply_runtime_activity_to_agents(&mut agents, &activity);
            Some(Ok(LocalDaemonResponse::AgentsListed { agents }))
        }
        LocalDaemonRequest::ListWorkflows(request) => {
            let session =
                match projected_session_or_absence(session_projection, &request.session_id)? {
                    Ok(session) => session,
                    Err(error) => return Some(Err(error)),
                };
            Some(Ok(LocalDaemonResponse::WorkflowsListed {
                workflows: session
                    .workflows()
                    .iter()
                    .filter(|workflow| request.include_archived || !workflow.is_archived())
                    .filter(|workflow| {
                        caller_metaagent_id.is_none_or(|metaagent_id| {
                            workflow.controlled_by_metaagent_id() == Some(metaagent_id)
                        })
                    })
                    .cloned()
                    .map(|workflow| workflow.redacted_for_user(caller_user_id))
                    .collect(),
            }))
        }
        LocalDaemonRequest::ResolveWorkflow(request) => {
            let session =
                match projected_session_or_absence(session_projection, &request.session_id)? {
                    Ok(session) => session,
                    Err(error) => return Some(Err(error)),
                };
            Some(
                projected_resolve_workflow(&session, &request.workflow_ref).and_then(|workflow| {
                    ensure_projected_workflow_metaagent_scope(
                        workflow.controlled_by_metaagent_id(),
                        caller_metaagent_id,
                        &request.workflow_ref,
                        "resolve workflow",
                    )?;
                    Ok(LocalDaemonResponse::WorkflowResolved {
                        workflow: workflow.redacted_for_user(caller_user_id),
                    })
                }),
            )
        }
        // Workflow run history is intentionally not served from the hot session projection.
        // The workflow lane merges active runs with the durable paginated history store.
        LocalDaemonRequest::ListWorkflowRuns(_) | LocalDaemonRequest::GetWorkflowRun(_) => None,
        LocalDaemonRequest::ListWorkflowWatchdogs(request) => {
            let session =
                match projected_session_or_absence(session_projection, &request.session_id)? {
                    Ok(session) => session,
                    Err(error) => return Some(Err(error)),
                };
            Some(
                projected_workflow_id(&session, request.workflow_ref.as_deref()).map(
                    |workflow_id| {
                        let watchdogs = session
                            .workflow_watchdogs()
                            .iter()
                            .filter(|watchdog| {
                                workflow_id
                                    .as_deref()
                                    .is_none_or(|id| watchdog.workflow_id() == id)
                            })
                            .cloned()
                            .collect();
                        LocalDaemonResponse::WorkflowWatchdogsListed { watchdogs }
                    },
                ),
            )
        }
        LocalDaemonRequest::ListWorkflowSchedules(request) => {
            let session =
                match projected_session_or_absence(session_projection, &request.session_id)? {
                    Ok(session) => session,
                    Err(error) => return Some(Err(error)),
                };
            Some(
                projected_workflow_id(&session, request.workflow_ref.as_deref()).map(
                    |workflow_id| {
                        let schedules = session
                            .workflow_watchdogs()
                            .iter()
                            .filter(|schedule| {
                                workflow_id
                                    .as_deref()
                                    .is_none_or(|id| schedule.workflow_id() == id)
                            })
                            .cloned()
                            .collect();
                        LocalDaemonResponse::WorkflowSchedulesListed { schedules }
                    },
                ),
            )
        }
        LocalDaemonRequest::ListWorkflowPromptQueues(request) => {
            let session =
                match projected_session_or_absence(session_projection, &request.session_id)? {
                    Ok(session) => session,
                    Err(error) => return Some(Err(error)),
                };
            Some(Ok(LocalDaemonResponse::WorkflowPromptQueuesListed {
                queues: match request.workflow_ref.as_deref() {
                    Some(workflow_ref) => {
                        let workflow_id = match projected_workflow_id(&session, Some(workflow_ref))
                        {
                            Ok(workflow_id) => workflow_id,
                            Err(error) => return Some(Err(error)),
                        };
                        workflow_id
                            .map(|workflow_id| {
                                session.workflow_prompt_queues_for_workflow(&workflow_id)
                            })
                            .unwrap_or_default()
                    }
                    None => session.workflow_prompt_queues().to_vec(),
                },
            }))
        }
        LocalDaemonRequest::ListQueuedWorkflowPrompts(request) => {
            let session =
                match projected_session_or_absence(session_projection, &request.session_id)? {
                    Ok(session) => session,
                    Err(error) => return Some(Err(error)),
                };
            Some(Ok(LocalDaemonResponse::QueuedWorkflowPromptsListed {
                queued_prompts: session.workflow_queued_prompts().iter().cloned().collect(),
            }))
        }
        _ => None,
    }
}

pub(crate) async fn execute_list_sessions_request(
    runtime_state: &KernelRuntimeState,
    _request: ListSessionsRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    Ok(LocalDaemonResponse::SessionsListed {
        sessions: runtime_state.list_session_snapshots(),
    })
}

pub(crate) async fn execute_resolve_session_request(
    runtime_state: &KernelRuntimeState,
    request: ResolveSessionRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    Ok(LocalDaemonResponse::SessionResolved {
        session: runtime_state.resolve_session_snapshot(request)?,
    })
}

pub(crate) async fn execute_get_session_state_request(
    runtime_state: &KernelRuntimeState,
    request: GetSessionStateRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    runtime_state.session_state_response(request)
}

pub(crate) async fn execute_get_room_environment_state_request(
    runtime_state: &KernelRuntimeState,
    request: GetRoomEnvironmentStateRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    runtime_state.schedule_room_environment_health_refresh(&request.session_id);
    runtime_state
        .room_environment_snapshot(&request.session_id)
        .map(|environment| LocalDaemonResponse::RoomEnvironmentState { environment })
        .map_err(|error| room_environment_read_error("environment.state.get", error))
}

pub(crate) async fn execute_get_room_environment_resource_inventory_request(
    runtime_state: &KernelRuntimeState,
    request: GetRoomEnvironmentResourceInventoryRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    runtime_state
        .room_environment_resource_inventory(&request.session_id, &request.slice_id)
        .await
        .map(|inventory| LocalDaemonResponse::RoomEnvironmentResourceInventory { inventory })
}

pub(crate) async fn execute_get_room_environment_tab_accessibility_request(
    runtime_state: &KernelRuntimeState,
    request: crate::local::GetRoomEnvironmentTabAccessibilityRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let snapshot = runtime_state
        .capture_browser_environment_snapshot(&request.session_id, &request.tab_id)
        .await?;
    let display_binding = if request.include_display_binding {
        Some(
            runtime_state
                .capture_room_page_display_binding(&snapshot)
                .await?,
        )
    } else {
        None
    };
    let (nodes, truncated) =
        crate::runtime::room_tab_outline::outline(&snapshot.accessibility_nodes);
    Ok(LocalDaemonResponse::RoomEnvironmentTabAccessibility {
        accessibility: crate::local::RoomEnvironmentTabAccessibility {
            display_binding,
            session_id: snapshot.session_id,
            tab_id: snapshot.tab_id,
            document_revision: snapshot.document_revision,
            nodes,
            truncated: truncated || snapshot.accessibility_truncated,
        },
    })
}

pub(crate) async fn execute_get_room_environment_events_request(
    runtime_state: &KernelRuntimeState,
    request: GetRoomEnvironmentEventsRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    runtime_state.schedule_room_environment_health_refresh(&request.session_id);
    runtime_state
        .room_environment_events_after(&request.session_id, request.cursor)
        .map(|replay| LocalDaemonResponse::RoomEnvironmentEvents { replay })
        .map_err(|error| room_environment_read_error("environment.events.get", error))
}

pub(crate) async fn execute_list_room_environment_action_history_request(
    runtime_state: &KernelRuntimeState,
    request: ListRoomEnvironmentActionHistoryRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    runtime_state
        .room_environment_action_history(
            &request.session_id,
            request.before_sequence,
            request.limit.unwrap_or(50) as usize,
        )
        .map(|page| LocalDaemonResponse::RoomEnvironmentActionHistoryListed { page })
        .map_err(|error| room_environment_read_error("environment.history.list", error))
}

fn room_environment_read_error(operation: &'static str, error: EnvironmentError) -> DaemonError {
    match error {
        EnvironmentError::RoomNotFound { session_id } => {
            DaemonError::SessionNotFound { session_id }
        }
        EnvironmentError::EnvironmentNotFound { session_id } => DaemonError::LocalTransport {
            operation,
            message: format!("environment_not_found: Room `{session_id}` has no Environment"),
        },
        other => DaemonError::LocalTransport {
            operation,
            message: format!("environment_state_unavailable: {other:?}"),
        },
    }
}

pub(crate) async fn execute_list_agents_request(
    runtime_state: &KernelRuntimeState,
    request: ListAgentsRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    Ok(runtime_state.list_agents_response(request))
}

pub(crate) async fn execute_session_read_request(
    runtime_state: &KernelRuntimeState,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    match request {
        LocalDaemonRequest::ListSessions(request) => {
            execute_list_sessions_request(runtime_state, request).await
        }
        LocalDaemonRequest::ResolveSession(request) => {
            execute_resolve_session_request(runtime_state, request).await
        }
        LocalDaemonRequest::GetSessionState(request) => {
            execute_get_session_state_request(runtime_state, request).await
        }
        LocalDaemonRequest::GetRoomEnvironmentState(request) => {
            execute_get_room_environment_state_request(runtime_state, request).await
        }
        LocalDaemonRequest::GetRoomEnvironmentSlice(request) => runtime_state
            .room_environment_slice(&request.session_id)
            .map(|binding| LocalDaemonResponse::RoomEnvironmentSlice { binding }),
        LocalDaemonRequest::GetRoomEnvironmentResourceInventory(request) => {
            execute_get_room_environment_resource_inventory_request(runtime_state, request).await
        }
        LocalDaemonRequest::GetRoomEnvironmentTabAccessibility(request) => {
            execute_get_room_environment_tab_accessibility_request(runtime_state, request).await
        }
        LocalDaemonRequest::GetRoomEnvironmentEvents(request) => {
            execute_get_room_environment_events_request(runtime_state, request).await
        }
        LocalDaemonRequest::ListRoomEnvironmentActionHistory(request) => {
            execute_list_room_environment_action_history_request(runtime_state, request).await
        }
        LocalDaemonRequest::ListAgents(request) => {
            execute_list_agents_request(runtime_state, request).await
        }
        _ => Err(DaemonError::LocalTransport {
            operation: "session read request",
            message: "unsupported session read request".to_string(),
        }),
    }
}

pub(crate) fn projected_session_or_absence(
    session_projection: &SessionStateProjectionStore,
    session_id: &str,
) -> Option<Result<RuntimeSession, DaemonError>> {
    if let Some(session) = session_projection.get(session_id) {
        return Some(Ok(session));
    }
    if session_projection.has_warmed_list() {
        return Some(Err(DaemonError::SessionNotFound {
            session_id: session_id.to_string(),
        }));
    }
    None
}

fn redacted_session_resolved_response(
    runtime_state: &KernelRuntimeState,
    session: RuntimeSession,
    caller_user_id: &str,
) -> Result<LocalDaemonResponse, DaemonError> {
    let history = runtime_state.durable_state_store();
    let caller_user_id =
        &runtime_state.room_member_user_id_in(session.owner_user_id(), caller_user_id);
    if !session.has_member(caller_user_id) {
        return Err(DaemonError::SessionAccessDenied {
            session_id: session.id().to_string(),
            user_id: caller_user_id.to_string(),
        });
    }
    Ok(LocalDaemonResponse::SessionResolved {
        session: session.redacted_for_user_with_workflow_history(caller_user_id, history)?,
    })
}
