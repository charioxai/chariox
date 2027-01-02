// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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

const SESSION_READ_SQLITE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(500);
static SESSION_READ_SQLITE_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

pub fn projected_session_state_response_in_memory(
    runtime_state: &KernelRuntimeState,
    session_projection: &SessionStateProjectionStore,
    request: &GetSessionStateRequest,
    caller_user_id: &str,
) -> Result<LocalDaemonResponse, DaemonError> {
    let agent_activity_revision = session_projection.change_sequence();
    let mut session = match session_projection.get(&request.session_id) {
        Some(session) => session,
        None => runtime_state.session_in_memory_for_read(&request.session_id)?,
    };
    let caller_user_id =
        &runtime_state.room_member_user_id_in(session.owner_user_id(), caller_user_id);
    if !session.has_member(caller_user_id) {
        return Err(DaemonError::SessionAccessDenied {
            session_id: session.id().to_string(),
            user_id: caller_user_id.to_string(),
        });
    }
    let agent_activity =
        runtime_state.agent_activity_in_memory_for_session(&session, Some(caller_user_id));
    let room_workflows =
        crate::runtime::projection::RoomWorkflowInventory::project(&session, caller_user_id);
    session.apply_projected_agent_activity(&agent_activity);
    let processes = runtime_state.session_agent_processes(&session);
    Ok(LocalDaemonResponse::SessionState {
        room_workflows,
        viewer_owns_room: false,
        agent_activity,
        agent_activity_revision,
        processes,
        jobs: Vec::new(),
        session,
    })
}

pub fn projected_list_sessions_response_in_memory(
    runtime_state: &KernelRuntimeState,
    session_projection: &SessionStateProjectionStore,
    caller_user_id: &str,
) -> LocalDaemonResponse {
    let sessions = session_projection
        .list()
        .unwrap_or_else(|| runtime_state.list_sessions_in_memory());
    let sessions = sessions
        .into_iter()
        .filter(|session| runtime_state.is_room_member(session, caller_user_id))
        .map(|mut session| {
            let member =
                runtime_state.room_member_user_id_in(session.owner_user_id(), caller_user_id);
            let activity = runtime_state.agent_activity_in_memory_for_session(&session, None);
            session.apply_projected_agent_activity(&activity);
            session.redacted_for_user(&member)
        })
        .collect();
    LocalDaemonResponse::SessionsListed { sessions }
}

pub fn projected_session_state_response(
    runtime_state: &KernelRuntimeState,
    session_projection: &SessionStateProjectionStore,
    request: &GetSessionStateRequest,
    caller_user_id: &str,
) -> Result<LocalDaemonResponse, DaemonError> {
    // The label is read before the session, so a state is never older than its revision.
    let agent_activity_revision = session_projection.change_sequence();
    let mut session = runtime_state.session_for_state_read(&request.session_id)?;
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
    session.apply_projected_agent_activity(&agent_activity);
    // Return unredacted session state here; `dispatch_pre_lane` applies the single
    // authoritative `redact_response_for_caller` pass so sub-agent processes and jobs
    // are filtered against the full agent roster before sub-agents are stripped. It also
    // says whether the caller owns the Room.
    let processes = runtime_state.session_agent_processes(&session);
    let jobs = runtime_state.session_jobs(session.id());
    Ok(LocalDaemonResponse::SessionState {
        room_workflows,
        viewer_owns_room: false,
        agent_activity,
        agent_activity_revision,
        processes,
        jobs,
        session,
    })
}

pub fn projected_resolve_session_response_in_memory(
    runtime_state: &KernelRuntimeState,
    session_projection: &SessionStateProjectionStore,
    request: &ResolveSessionRequest,
    caller_user_id: &str,
) -> Option<Result<LocalDaemonResponse, DaemonError>> {
    if let Some(session) = session_projection
        .resolve_session_ref(&request.session_ref, request.workspace_id.as_deref())
    {
        return Some(redacted_session_resolved_response_in_memory(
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
        return Some(redacted_session_resolved_response_in_memory(
            runtime_state,
            session,
            caller_user_id,
        ));
    }
    None
}

pub fn projected_resolve_session_response(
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

pub async fn projected_list_sessions_response(
    runtime_state: &KernelRuntimeState,
    session_projection: &SessionStateProjectionStore,
    caller_user_id: &str,
) -> Result<LocalDaemonResponse, DaemonError> {
    let sessions = session_projection.list().unwrap_or_else(|| {
        let sessions = runtime_state.list_sessions_for_read();
        session_projection.update_list(sessions.clone());
        sessions
    });
    let sessions = sessions
        .into_iter()
        .filter(|session| runtime_state.is_room_member(session, caller_user_id))
        .map(|session| {
            let member =
                runtime_state.room_member_user_id_in(session.owner_user_id(), caller_user_id);
            runtime_state
                .with_live_agent_activity(session)
                .redacted_for_user_with_workflow_history(
                    &member,
                    runtime_state.durable_state_store(),
                )
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(LocalDaemonResponse::SessionsListed { sessions })
}

pub async fn projected_session_read_response(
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
            if runtime_state
                .durable_state_store()
                .require_writer_healthy()
                .is_err()
            {
                return Some(projected_session_state_response_in_memory(
                    runtime_state,
                    session_projection,
                    request,
                    caller_user_id,
                ));
            }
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
                        // runs off the async workers that carry the relay link, bounded so
                        // a frozen volume falls back to in-memory projection instead of stalling.
                        let (runtime_state, session_projection, request, caller_user_id) = (
                            runtime_state.clone(),
                            session_projection.clone(),
                            request.clone(),
                            caller_user_id.to_string(),
                        );
                        async move {
                            let Ok(Ok(permit)) = tokio::time::timeout(
                                SESSION_READ_SQLITE_TIMEOUT,
                                SESSION_READ_SQLITE_SLOTS.acquire(),
                            )
                            .await
                            else {
                                return projected_session_state_response_in_memory(
                                    &runtime_state,
                                    &session_projection,
                                    &request,
                                    &caller_user_id,
                                );
                            };
                            let (rt, proj, req, caller) = (
                                runtime_state.clone(),
                                session_projection.clone(),
                                request.clone(),
                                caller_user_id.clone(),
                            );
                            let task = tokio::task::spawn_blocking(move || {
                                let _permit = permit;
                                projected_session_state_response(&rt, &proj, &req, &caller)
                            });
                            match tokio::time::timeout(SESSION_READ_SQLITE_TIMEOUT, task).await {
                                Ok(Ok(result)) => result,
                                Ok(Err(error)) => Err(DaemonError::LocalTransport {
                                    operation: "read session state",
                                    message: error.to_string(),
                                }),
                                Err(_) => projected_session_state_response_in_memory(
                                    &runtime_state,
                                    &session_projection,
                                    &request,
                                    &caller_user_id,
                                ),
                            }
                        }
                    })
                    .await,
            );
        }
    }
    if let LocalDaemonRequest::ResolveSession(request) = request {
        if runtime_state
            .durable_state_store()
            .require_writer_healthy()
            .is_err()
        {
            if let Some(response) = projected_resolve_session_response_in_memory(
                runtime_state,
                session_projection,
                request,
                caller_user_id,
            ) {
                return Some(response);
            }
        } else {
            let permit = tokio::time::timeout(
                SESSION_READ_SQLITE_TIMEOUT,
                SESSION_READ_SQLITE_SLOTS.acquire(),
            )
            .await;
            let Ok(Ok(permit)) = permit else {
                if let Some(response) = projected_resolve_session_response_in_memory(
                    runtime_state,
                    session_projection,
                    request,
                    caller_user_id,
                ) {
                    return Some(response);
                }
                return None;
            };
            let (rt, proj, req, caller) = (
                runtime_state.clone(),
                session_projection.clone(),
                request.clone(),
                caller_user_id.to_string(),
            );
            let task = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                projected_resolve_session_response(&rt, &proj, &req, &caller)
            });
            match tokio::time::timeout(SESSION_READ_SQLITE_TIMEOUT, task).await {
                Ok(Ok(Some(response))) => return Some(response),
                Ok(Ok(None)) => {}
                Ok(Err(_)) | Err(_) => {
                    if let Some(response) = projected_resolve_session_response_in_memory(
                        runtime_state,
                        session_projection,
                        request,
                        caller_user_id,
                    ) {
                        return Some(response);
                    }
                }
            }
        }
    }
    if matches!(request, LocalDaemonRequest::ListSessions(_)) {
        if runtime_state
            .durable_state_store()
            .require_writer_healthy()
            .is_err()
        {
            return Some(Ok(projected_list_sessions_response_in_memory(
                runtime_state,
                session_projection,
                caller_user_id,
            )));
        }
        let Ok(Ok(permit)) = tokio::time::timeout(
            SESSION_READ_SQLITE_TIMEOUT,
            SESSION_READ_SQLITE_SLOTS.acquire(),
        )
        .await
        else {
            return Some(Ok(projected_list_sessions_response_in_memory(
                runtime_state,
                session_projection,
                caller_user_id,
            )));
        };
        let (rt, proj, caller) = (
            runtime_state.clone(),
            session_projection.clone(),
            caller_user_id.to_string(),
        );
        let task = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let sessions = proj.list().unwrap_or_else(|| {
                let sessions = rt.list_sessions_for_read();
                proj.update_list(sessions.clone());
                sessions
            });
            let sessions = sessions
                .into_iter()
                .filter(|session| rt.is_room_member(session, &caller))
                .map(|session| {
                    let member = rt.room_member_user_id_in(session.owner_user_id(), &caller);
                    rt.with_live_agent_activity(session)
                        .redacted_for_user_with_workflow_history(&member, rt.durable_state_store())
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(LocalDaemonResponse::SessionsListed { sessions })
        });
        return Some(
            match tokio::time::timeout(SESSION_READ_SQLITE_TIMEOUT, task).await {
                Ok(Ok(result)) => result,
                Ok(Err(error)) => Err(DaemonError::LocalTransport {
                    operation: "list sessions",
                    message: error.to_string(),
                }),
                Err(_) => Ok(projected_list_sessions_response_in_memory(
                    runtime_state,
                    session_projection,
                    caller_user_id,
                )),
            },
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

pub fn projected_session_inspection_response(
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
            let activity = redact_agent_activity_for_session(activity, &session, caller_user_id);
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

pub async fn execute_list_sessions_request(
    runtime_state: &KernelRuntimeState,
    _request: ListSessionsRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    Ok(LocalDaemonResponse::SessionsListed {
        sessions: runtime_state
            .list_sessions_for_read()
            .into_iter()
            .map(|session| runtime_state.with_live_agent_activity(session))
            .collect(),
    })
}

pub async fn execute_resolve_session_request(
    runtime_state: &KernelRuntimeState,
    request: ResolveSessionRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let session = runtime_state.resolve_session_for_read(request)?;
    Ok(LocalDaemonResponse::SessionResolved {
        session: runtime_state.with_live_agent_activity(session),
    })
}

pub async fn execute_get_session_state_request(
    runtime_state: &KernelRuntimeState,
    request: GetSessionStateRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    runtime_state.session_state_response(request)
}

pub async fn execute_get_room_environment_state_request(
    runtime_state: &KernelRuntimeState,
    request: GetRoomEnvironmentStateRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    runtime_state.schedule_room_environment_health_refresh(&request.session_id);
    runtime_state
        .room_environment_snapshot(&request.session_id)
        .map(|environment| LocalDaemonResponse::RoomEnvironmentState { environment })
        .map_err(|error| room_environment_read_error("environment.state.get", error))
}

pub async fn execute_get_room_environment_resource_inventory_request(
    runtime_state: &KernelRuntimeState,
    request: GetRoomEnvironmentResourceInventoryRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    runtime_state
        .room_environment_resource_inventory(&request.session_id, &request.slice_id)
        .await
        .map(|inventory| LocalDaemonResponse::RoomEnvironmentResourceInventory { inventory })
}

pub async fn execute_get_room_environment_tab_accessibility_request(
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

pub async fn execute_get_room_environment_events_request(
    runtime_state: &KernelRuntimeState,
    request: GetRoomEnvironmentEventsRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    runtime_state.schedule_room_environment_health_refresh(&request.session_id);
    runtime_state
        .room_environment_events_after(&request.session_id, request.cursor)
        .map(|replay| LocalDaemonResponse::RoomEnvironmentEvents { replay })
        .map_err(|error| room_environment_read_error("environment.events.get", error))
}

pub async fn execute_list_room_environment_action_history_request(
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

pub async fn execute_list_agents_request(
    runtime_state: &KernelRuntimeState,
    request: ListAgentsRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    Ok(runtime_state.list_agents_response(request))
}

pub async fn execute_session_read_request(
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

pub fn projected_session_or_absence(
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

fn redacted_session_resolved_response_in_memory(
    runtime_state: &KernelRuntimeState,
    mut session: RuntimeSession,
    caller_user_id: &str,
) -> Result<LocalDaemonResponse, DaemonError> {
    let caller_user_id =
        &runtime_state.room_member_user_id_in(session.owner_user_id(), caller_user_id);
    if !session.has_member(caller_user_id) {
        return Err(DaemonError::SessionAccessDenied {
            session_id: session.id().to_string(),
            user_id: caller_user_id.to_string(),
        });
    }
    let activity =
        runtime_state.agent_activity_in_memory_for_session(&session, Some(caller_user_id));
    session.apply_projected_agent_activity(&activity);
    Ok(LocalDaemonResponse::SessionResolved {
        session: session.redacted_for_user(caller_user_id),
    })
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
        session: runtime_state
            .with_live_agent_activity(session)
            .redacted_for_user_with_workflow_history(caller_user_id, history)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{DaemonApp, KernelSessionService};
    use crate::config::DaemonConfig;
    use crate::provider::LaunchProviderRequest;
    use crate::runtime::state::provider_launch_owned_state::owned_runtime_state;
    use crate::session::DEFAULT_LOCAL_USER_ID;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    #[tokio::test]
    async fn list_and_resolve_session_reads_do_not_build_full_snapshots() {
        let worktree = crate::test_support::TestWorktree::new("session-read-no-full-snapshot");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request().with_alias("read-path-check"))
            .expect("session should be created");
        let run = app
            .launch_provider(
                LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "default",
                )
                .with_agent_id(agent.id()),
            )
            .expect("provider run should launch");
        let session_id = session.id().to_string();
        let workspace_id = session.workspace_id().to_string();
        let run_id = run.id().to_string();

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let cold_projection = SessionStateProjectionStore::default();

        let _ = KernelRuntimeState::take_session_snapshot_builds();
        let projected_list =
            projected_list_sessions_response(&runtime, &cold_projection, DEFAULT_LOCAL_USER_ID)
                .await
                .expect("projected ListSessions should succeed");
        assert_eq!(
            KernelRuntimeState::take_session_snapshot_builds(),
            0,
            "projected ListSessions must not build full Room snapshots"
        );
        let LocalDaemonResponse::SessionsListed { sessions } = projected_list else {
            panic!("expected SessionsListed, got {projected_list:?}");
        };
        let listed = sessions
            .iter()
            .find(|item| item.id() == session_id)
            .expect("projected ListSessions should include the created Room");
        assert_eq!(listed.agents().len(), 1);
        assert_eq!(listed.active_provider_run_id(), Some(run_id.as_str()));

        let _ = KernelRuntimeState::take_session_snapshot_builds();
        let direct_list = execute_list_sessions_request(&runtime, ListSessionsRequest)
            .await
            .expect("execute ListSessions should succeed");
        assert_eq!(
            KernelRuntimeState::take_session_snapshot_builds(),
            0,
            "execute ListSessions must not build full Room snapshots"
        );
        let LocalDaemonResponse::SessionsListed { sessions } = direct_list else {
            panic!("expected SessionsListed, got {direct_list:?}");
        };
        let listed = sessions
            .iter()
            .find(|item| item.id() == session_id)
            .expect("execute ListSessions should include the created Room");
        assert_eq!(listed.agents().len(), 1);
        assert_eq!(listed.active_provider_run_id(), Some(run_id.as_str()));

        let seq_before = runtime.room_list_change_sequence();
        let _ = KernelRuntimeState::take_session_snapshot_builds();
        let resolved = execute_resolve_session_request(
            &runtime,
            ResolveSessionRequest {
                session_ref: "read-path-check".to_string(),
                workspace_id: Some(workspace_id),
            },
        )
        .await
        .expect("execute ResolveSession should succeed");
        assert_eq!(
            KernelRuntimeState::take_session_snapshot_builds(),
            0,
            "execute ResolveSession must not build full Room snapshots"
        );
        assert_eq!(
            runtime.room_list_change_sequence(),
            seq_before,
            "ResolveSession read must not republish room projections"
        );
        let LocalDaemonResponse::SessionResolved { session: resolved } = resolved else {
            panic!("expected SessionResolved, got {resolved:?}");
        };
        assert_eq!(resolved.id(), session_id);
        assert_eq!(resolved.agents().len(), 1);
        assert_eq!(resolved.active_provider_run_id(), Some(run_id.as_str()));
    }

    #[tokio::test]
    async fn list_sessions_reports_active_prompts_on_direct_cold_and_warm_reads() {
        use crate::attachment::{AttachRequest, ClientCapabilityLevel};
        use crate::session::{CollaborationLevel, PromptQueueItem, PromptStatus};

        let worktree = crate::test_support::TestWorktree::new("list-live-agents");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
        let (room, agent) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                room.id(),
                "reader",
                ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        app.sessions_mut()
            .create_session_invite(
                room.id(),
                "invite".into(),
                DEFAULT_LOCAL_USER_ID.into(),
                None,
                Some(1),
                CollaborationLevel::Private,
            )
            .unwrap();
        app.sessions_mut()
            .join_session_invite(
                room.id(),
                "invite",
                "guest".into(),
                crate::session::unix_epoch_ms(),
            )
            .unwrap();
        let prompt = PromptQueueItem::new(
            "prompt-list",
            attachment.id(),
            agent.id(),
            "start",
            PromptStatus::Queued,
        );
        app.prompt_owner_submit_prepared_prompt(room.id(), prompt, false)
            .unwrap();
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let projection = SessionStateProjectionStore::default();
        let check = |response, busy| {
            let LocalDaemonResponse::SessionsListed { sessions } = response else {
                panic!("expected SessionsListed")
            };
            let listed = sessions.iter().find(|r| r.id() == room.id()).unwrap();
            let found = listed
                .agents()
                .iter()
                .find(|a| a.id() == agent.id())
                .unwrap();
            assert_eq!(found.is_processing(), busy);
            assert_eq!(found.state() == crate::agent::AgentState::Working, busy);
        };
        check(
            execute_list_sessions_request(&runtime, ListSessionsRequest)
                .await
                .unwrap(),
            true,
        );
        for user in [DEFAULT_LOCAL_USER_ID, "guest", DEFAULT_LOCAL_USER_ID] {
            check(
                projected_list_sessions_response(&runtime, &projection, user)
                    .await
                    .unwrap(),
                user == DEFAULT_LOCAL_USER_ID,
            );
        }
        assert!(!projection.get(room.id()).unwrap().agents()[0].is_processing());
    }

    #[tokio::test]
    async fn cold_projected_list_sessions_for_non_member_does_not_hide_owner_rooms_in_cache() {
        let worktree = crate::test_support::TestWorktree::new("session-read-cold-cache-isolation");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, _agent) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let session_id = session.id().to_string();

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let cold_projection = SessionStateProjectionStore::default();

        let non_member =
            projected_list_sessions_response(&runtime, &cold_projection, "remote-non-member")
                .await
                .expect("non-member ListSessions should succeed");
        let LocalDaemonResponse::SessionsListed {
            sessions: non_member_sessions,
        } = non_member
        else {
            panic!("expected SessionsListed");
        };
        assert!(non_member_sessions.is_empty());

        let owner =
            projected_list_sessions_response(&runtime, &cold_projection, DEFAULT_LOCAL_USER_ID)
                .await
                .expect("owner ListSessions should succeed");
        let LocalDaemonResponse::SessionsListed {
            sessions: owner_sessions,
        } = owner
        else {
            panic!("expected SessionsListed");
        };
        assert!(
            owner_sessions.iter().any(|item| item.id() == session_id),
            "cold non-member ListSessions must not poison session_projection and hide owner Rooms"
        );
    }

    #[tokio::test]
    async fn row2348_list_and_resolve_sessions_project_live_processing_without_leaking_to_private_collaborators(
    ) {
        let worktree =
            crate::test_support::TestWorktree::new("session-read-row2348-live-processing");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request().with_alias("row2348-room"))
            .expect("session should be created");
        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        let workspace_id = session.workspace_id().to_string();
        let run = app
            .launch_provider(
                LaunchProviderRequest::new(
                    &session_id,
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "default",
                )
                .with_agent_id(&agent_id),
            )
            .expect("provider run should launch");
        let attachment_id = {
            let mut sessions = app.sessions_mut();
            app.attachments()
                .attach(
                    &mut sessions,
                    crate::attachment::AttachRequest::new(
                        &session_id,
                        "cli-row2348",
                        crate::attachment::ClientCapabilityLevel::FullTerminal,
                    ),
                )
                .expect("attachment should attach")
                .id()
                .to_string()
        };
        // Add a private collaborator who cannot view agent trace: must still see idle/not processing.
        {
            let mut sessions = app.sessions_mut();
            sessions
                .create_session_invite(
                    &session_id,
                    "inv-row2348-private".to_string(),
                    DEFAULT_LOCAL_USER_ID.to_string(),
                    None,
                    Some(1),
                    crate::session::CollaborationLevel::Private,
                )
                .expect("private invite should create");
            sessions
                .join_session_invite(
                    &session_id,
                    "inv-row2348-private",
                    "collab-private".to_string(),
                    crate::session::unix_epoch_ms(),
                )
                .expect("private collaborator should join");
        }
        let prepared = crate::session::PromptQueueItem::new(
            "pending-draft:row2348",
            &attachment_id,
            &agent_id,
            "run a turn",
            crate::session::PromptStatus::Queued,
        );
        let outcome = app
            .prompt_owner_submit_prepared_prompt(&session_id, prepared, false)
            .expect("prompt should submit");
        let crate::session::PromptSubmissionOutcome::Started { prompt } = outcome else {
            panic!("expected prompt to start immediately");
        };
        app.mark_active_prompt_delivery(
            &session_id,
            &agent_id,
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(run.id().to_string()),
            run.provider_session_id().map(str::to_string),
        )
        .expect("prompt delivery should record");
        crate::transport::flow_control::note_prompt_started(&mut app, run.id());

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let projection = SessionStateProjectionStore::default();

        let assert_agent_state = |room: &RuntimeSession,
                                  want_processing: bool,
                                  want_state: crate::agent::AgentState,
                                  context: &str| {
            let found = room
                .agents()
                .iter()
                .find(|item| item.id() == agent_id)
                .unwrap_or_else(|| panic!("{context}: agent missing"));
            assert_eq!(
                found.is_processing(),
                want_processing,
                "{context}: unexpected is_processing"
            );
            assert_eq!(found.state(), want_state, "{context}: unexpected state");
        };

        // 1. Cold projected ListSessions (populates projection cache without full snapshot builds).
        let _ = KernelRuntimeState::take_session_snapshot_builds();
        let LocalDaemonResponse::SessionsListed { sessions } =
            projected_list_sessions_response(&runtime, &projection, DEFAULT_LOCAL_USER_ID)
                .await
                .expect("cold projected ListSessions should succeed")
        else {
            panic!("expected SessionsListed");
        };
        assert_eq!(KernelRuntimeState::take_session_snapshot_builds(), 0);
        let cold_room = sessions.iter().find(|s| s.id() == session_id).unwrap();
        assert_agent_state(
            cold_room,
            true,
            crate::agent::AgentState::Working,
            "cold projected ListSessions",
        );

        // 2. Warm projected ListSessions (reads from projection cache).
        let LocalDaemonResponse::SessionsListed { sessions } =
            projected_list_sessions_response(&runtime, &projection, DEFAULT_LOCAL_USER_ID)
                .await
                .expect("warm projected ListSessions should succeed")
        else {
            panic!("expected SessionsListed");
        };
        let warm_room = sessions.iter().find(|s| s.id() == session_id).unwrap();
        assert_agent_state(
            warm_room,
            true,
            crate::agent::AgentState::Working,
            "warm projected ListSessions",
        );

        // 3. Direct execute_list_sessions_request.
        let LocalDaemonResponse::SessionsListed { sessions } =
            execute_list_sessions_request(&runtime, ListSessionsRequest)
                .await
                .expect("execute ListSessions should succeed")
        else {
            panic!("expected SessionsListed");
        };
        let direct_room = sessions.iter().find(|s| s.id() == session_id).unwrap();
        assert_agent_state(
            direct_room,
            true,
            crate::agent::AgentState::Working,
            "execute ListSessions",
        );

        // 4. Warm projected ResolveSession and direct execute_resolve_session_request.
        let LocalDaemonResponse::SessionResolved {
            session: projected_resolved,
        } = projected_resolve_session_response(
            &runtime,
            &projection,
            &ResolveSessionRequest {
                session_ref: "row2348-room".to_string(),
                workspace_id: Some(workspace_id.clone()),
            },
            DEFAULT_LOCAL_USER_ID,
        )
        .expect("warm projected ResolveSession should hit cache")
        .expect("warm projected ResolveSession should succeed")
        else {
            panic!("expected SessionResolved");
        };
        assert_agent_state(
            &projected_resolved,
            true,
            crate::agent::AgentState::Working,
            "warm projected ResolveSession",
        );

        let LocalDaemonResponse::SessionResolved {
            session: direct_resolved,
        } = execute_resolve_session_request(
            &runtime,
            ResolveSessionRequest {
                session_ref: "row2348-room".to_string(),
                workspace_id: Some(workspace_id),
            },
        )
        .await
        .expect("execute ResolveSession should succeed")
        else {
            panic!("expected SessionResolved");
        };
        assert_agent_state(
            &direct_resolved,
            true,
            crate::agent::AgentState::Working,
            "execute ResolveSession",
        );

        // 5. Private collaborator must NOT see owner's agent as processing.
        let LocalDaemonResponse::SessionsListed {
            sessions: collab_sessions,
        } = projected_list_sessions_response(&runtime, &projection, "collab-private")
            .await
            .expect("collaborator ListSessions should succeed")
        else {
            panic!("expected SessionsListed");
        };
        let collab_room = collab_sessions
            .iter()
            .find(|s| s.id() == session_id)
            .unwrap();
        assert_agent_state(
            collab_room,
            false,
            crate::agent::AgentState::Idle,
            "private collaborator ListSessions",
        );

        // 6. Once the turn completes, ListSessions and ResolveSession return to not processing.
        {
            let mut guard = app.lock().await;
            guard
                .prompt_owner_complete_active_prompt_only(&session_id, &agent_id)
                .expect("active prompt should complete");
            crate::transport::flow_control::clear_prompt_activity(&mut guard, run.id());
        }
        projection.update_list(runtime.list_sessions_for_read());
        let LocalDaemonResponse::SessionsListed {
            sessions: idle_sessions,
        } = projected_list_sessions_response(&runtime, &projection, DEFAULT_LOCAL_USER_ID)
            .await
            .expect("idle projected ListSessions should succeed")
        else {
            panic!("expected SessionsListed");
        };
        let idle_room = idle_sessions.iter().find(|s| s.id() == session_id).unwrap();
        let idle_agent = idle_room
            .agents()
            .iter()
            .find(|item| item.id() == agent_id)
            .expect("idle agent present");
        assert!(
            !idle_agent.is_processing(),
            "settled projected ListSessions must report is_processing = false"
        );
        assert_ne!(
            idle_agent.state(),
            crate::agent::AgentState::Working,
            "settled projected ListSessions must not remain Working"
        );
    }
}
