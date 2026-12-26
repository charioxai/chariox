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

fn project_session_agents_for_read(
    runtime_state: &KernelRuntimeState,
    mut session: RuntimeSession,
) -> RuntimeSession {
    let activity = runtime_state.agent_activity_status_for_session(&session);
    session.apply_projected_agent_activity(&activity);
    session
}

pub async fn projected_list_sessions_response(
    runtime_state: &KernelRuntimeState,
    session_projection: &SessionStateProjectionStore,
    caller_user_id: &str,
) -> Result<LocalDaemonResponse, DaemonError> {
    let all_sessions = if let Some(sessions) = session_projection.list() {
        sessions
    } else {
        let all_sessions = runtime_state.list_sessions_for_read();
        session_projection.update_list(all_sessions.clone());
        all_sessions
    };
    let sessions = all_sessions
        .into_iter()
        .filter(|session| runtime_state.is_room_member(session, caller_user_id))
        .map(|session| {
            let session = project_session_agents_for_read(runtime_state, session);
            let member_user_id =
                runtime_state.room_member_user_id_in(session.owner_user_id(), caller_user_id);
            session.redacted_for_user_with_workflow_history(
                &member_user_id,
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
    let sessions = runtime_state
        .list_sessions_for_read()
        .into_iter()
        .map(|session| project_session_agents_for_read(runtime_state, session))
        .collect();
    Ok(LocalDaemonResponse::SessionsListed { sessions })
}

pub async fn execute_resolve_session_request(
    runtime_state: &KernelRuntimeState,
    request: ResolveSessionRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    let session = project_session_agents_for_read(
        runtime_state,
        runtime_state.resolve_session_for_read(request)?,
    );
    Ok(LocalDaemonResponse::SessionResolved { session })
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
    let session = project_session_agents_for_read(runtime_state, session);
    Ok(LocalDaemonResponse::SessionResolved {
        session: session.redacted_for_user_with_workflow_history(caller_user_id, history)?,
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
    async fn row_2195_list_and_resolve_session_reads_follow_live_turn_and_clear_stale_working() {
        let worktree = crate::test_support::TestWorktree::new("session-read-agent-activity");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request().with_alias("working-label-check"))
            .expect("session should be created");
        let attachment = KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-working-label",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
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
        let run_id = run.id().to_string();
        app.submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "working turn\n",
            Vec::new(),
        )
        .expect("prompt should start");
        let session_id = session.id().to_string();
        let workspace_id = session.workspace_id().to_string();
        let agent_id = agent.id().to_string();

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let projection = SessionStateProjectionStore::default();

        // While the turn runs, ListSessions and ResolveSession must project Working.
        let _ = KernelRuntimeState::take_session_snapshot_builds();
        let LocalDaemonResponse::SessionsListed { sessions } =
            projected_list_sessions_response(&runtime, &projection, DEFAULT_LOCAL_USER_ID)
                .await
                .expect("projected ListSessions should succeed while working")
        else {
            panic!("expected SessionsListed");
        };
        assert_eq!(KernelRuntimeState::take_session_snapshot_builds(), 0);
        let listed_agent = sessions
            .iter()
            .find(|item| item.id() == session_id)
            .expect("session should be listed")
            .agents()
            .iter()
            .find(|item| item.id() == agent_id)
            .expect("agent should be listed");
        assert_eq!(
            listed_agent.state(),
            crate::agent::AgentState::Working,
            "projected ListSessions must show Working during an active turn"
        );
        assert!(listed_agent.is_processing());

        let LocalDaemonResponse::SessionsListed { sessions } =
            execute_list_sessions_request(&runtime, ListSessionsRequest)
                .await
                .expect("direct ListSessions should succeed while working")
        else {
            panic!("expected SessionsListed");
        };
        let direct_agent = sessions
            .iter()
            .find(|item| item.id() == session_id)
            .expect("session should be listed")
            .agents()
            .iter()
            .find(|item| item.id() == agent_id)
            .expect("agent should be listed");
        assert_eq!(
            direct_agent.state(),
            crate::agent::AgentState::Working,
            "direct ListSessions must show Working during an active turn"
        );

        let LocalDaemonResponse::SessionResolved { session: resolved } =
            projected_resolve_session_response(
                &runtime,
                &projection,
                &ResolveSessionRequest {
                    session_ref: "working-label-check".to_string(),
                    workspace_id: Some(workspace_id.clone()),
                },
                DEFAULT_LOCAL_USER_ID,
            )
            .expect("projected ResolveSession should hit warmed cache")
            .expect("projected ResolveSession should succeed")
        else {
            panic!("expected SessionResolved");
        };
        assert_eq!(
            resolved.agents()[0].state(),
            crate::agent::AgentState::Working,
            "projected ResolveSession must show Working during an active turn"
        );

        // Once the turn completes cleanly, ListSessions preserves Focused and clears processing.
        runtime
            .owned
            .complete_local_prompt_without_advance_if_matches(
                &session_id,
                &agent_id,
                Some(&run_id),
                None,
            )
            .expect("active prompt should complete")
            .expect("active prompt completion should settle");
        let refreshed_focused = runtime
            .owned
            .session_snapshot(&session_id)
            .expect("session snapshot should refresh");
        projection.update_list(vec![refreshed_focused]);

        let LocalDaemonResponse::SessionsListed { sessions } =
            projected_list_sessions_response(&runtime, &projection, DEFAULT_LOCAL_USER_ID)
                .await
                .expect("projected ListSessions should succeed after turn ends")
        else {
            panic!("expected SessionsListed");
        };
        let listed_after_turn = sessions
            .iter()
            .find(|item| item.id() == session_id)
            .expect("session should be listed")
            .agents()
            .iter()
            .find(|item| item.id() == agent_id)
            .expect("agent should be listed");
        assert_eq!(
            listed_after_turn.state(),
            crate::agent::AgentState::Focused,
            "ending a turn must restore Focused (cache must not be overwritten with Working)"
        );
        assert!(!listed_after_turn.is_processing());

        // Even if stale stored AgentState::Working lingers in agent_store,
        // ListSessions and ResolveSession must still show Idle and not Working.
        runtime
            .owned
            .agent_store
            .set_agent_state(&agent_id, crate::agent::AgentState::Working)
            .expect("stale stored Working should set");
        runtime
            .owned
            .agent_store
            .set_agent_processing(&agent_id, true)
            .expect("stale processing should set");
        let refreshed = runtime
            .owned
            .session_snapshot(&session_id)
            .expect("session snapshot should refresh");
        projection.update_list(vec![refreshed]);

        let LocalDaemonResponse::SessionsListed { sessions } =
            projected_list_sessions_response(&runtime, &projection, DEFAULT_LOCAL_USER_ID)
                .await
                .expect("projected ListSessions should succeed when idle")
        else {
            panic!("expected SessionsListed");
        };
        let listed_idle = sessions
            .iter()
            .find(|item| item.id() == session_id)
            .expect("session should be listed")
            .agents()
            .iter()
            .find(|item| item.id() == agent_id)
            .expect("agent should be listed");
        assert_eq!(
            listed_idle.state(),
            crate::agent::AgentState::Idle,
            "idle agent must not keep Working in projected ListSessions"
        );
        assert!(!listed_idle.is_processing());

        let LocalDaemonResponse::SessionsListed { sessions } =
            execute_list_sessions_request(&runtime, ListSessionsRequest)
                .await
                .expect("direct ListSessions should succeed when idle")
        else {
            panic!("expected SessionsListed");
        };
        let direct_idle = sessions
            .iter()
            .find(|item| item.id() == session_id)
            .expect("session should be listed")
            .agents()
            .iter()
            .find(|item| item.id() == agent_id)
            .expect("agent should be listed");
        assert_eq!(
            direct_idle.state(),
            crate::agent::AgentState::Idle,
            "idle agent must not keep Working in direct ListSessions"
        );
        assert!(!direct_idle.is_processing());

        let LocalDaemonResponse::SessionResolved { session: resolved } =
            execute_resolve_session_request(
                &runtime,
                ResolveSessionRequest {
                    session_ref: "working-label-check".to_string(),
                    workspace_id: Some(workspace_id),
                },
            )
            .await
            .expect("direct ResolveSession should succeed when idle")
        else {
            panic!("expected SessionResolved");
        };
        assert_eq!(
            resolved.agents()[0].state(),
            crate::agent::AgentState::Idle,
            "idle agent must not keep Working in direct ResolveSession"
        );
        assert!(!resolved.agents()[0].is_processing());
    }
}
