// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::error::DaemonError;
use crate::local::LocalDaemonResponse;
use crate::runtime::projection::{DaemonConfigProjectionStore, ProviderRunProjectionStore};
use crate::runtime::provider_process_control::provider_processes_visible_to_user_from_projection;
use crate::runtime::session_projection_refresh::redact_agent_activity_for_session;
use crate::session::RuntimeSession;

mod guest_turn_response;

/// Who reads an answer, beside the user it is for.
#[derive(Clone, Default)]
pub struct AnswerReader<'a> {
    /// An agent asked. It has its owner's sight, but the key in the address of an HTTP trigger
    /// does not go into a model's context (row 2000); `chariox.vault.generate` stores the address
    /// for it instead.
    pub for_agent: bool,
    /// Set for a caller that is the `local` member of a room older than the machine's enrollment
    /// when it is the enrolled owner. An answer to a request that names no single room, a fork or
    /// an archived project, finds the caller's identity in each of its rooms with it.
    pub room_members: Option<&'a DaemonConfigProjectionStore>,
    /// Set to the caller's own Room when an agent reads on a guest's words: strips email/plan
    /// identity fields and filters cross-Room usage attribution to this Room only.
    pub guest_room_scope: Option<String>,
}

/// `caller_user_id` is the identity the room stores for the caller (what the caller may see);
/// `authenticated_user_id` is who the caller authenticated as. They differ only for the enrolled
/// owner in a room that predates enrollment, and each owns the resources stored under it.
///
pub fn redact_response_for_caller(
    response: LocalDaemonResponse,
    caller_user_id: &str,
    authenticated_user_id: &str,
    reader: AnswerReader<'_>,
    provider_run_projection: &ProviderRunProjectionStore,
    workflow_run_context: Option<&RuntimeSession>,
    workflow_history: Option<&crate::durable_state::DurableKernelStateStore>,
) -> Result<LocalDaemonResponse, DaemonError> {
    // The session tells whose agent the trigger prompts; an agent that is gone has no owner here.
    let redact_trigger = |mut trigger: crate::session::AgentTrigger, session: &RuntimeSession| {
        if reader.for_agent
            || !session.agents().iter().any(|agent| {
                agent.id() == trigger.agent_id() && agent.owner_user_id() == caller_user_id
            })
        {
            trigger.forget_address_key();
        }
        trigger
    };
    let redact_session_for = |session: RuntimeSession,
                              user_id: &str|
     -> Result<RuntimeSession, DaemonError> {
        let mut session = match workflow_history {
            Some(history) => session.redacted_for_user_with_workflow_history(user_id, history)?,
            None => session.redacted_for_user(user_id),
        };
        // Full trace visibility does not authorize reading another user's provider run.
        // Attach must not direct the client to a run the provider API will refuse.
        if session.active_provider_run_id().is_some_and(|id| {
            provider_run_projection.get(id).map_or_else(
                || session.owner_user_id() != user_id,
                |run| !run.owned_by(user_id),
            )
        }) {
            session.set_active_provider_run(None);
        }
        if reader.for_agent {
            session.forget_address_keys();
        }
        Ok(session)
    };
    let redact_session = |session: RuntimeSession| redact_session_for(session, caller_user_id);
    let redacted = match response {
        LocalDaemonResponse::AgentTriggerCreated { trigger, session } => {
            LocalDaemonResponse::AgentTriggerCreated {
                trigger: redact_trigger(trigger, &session),
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::AgentTriggerUpdated { trigger, session } => {
            LocalDaemonResponse::AgentTriggerUpdated {
                trigger: redact_trigger(trigger, &session),
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::AgentTriggerDeleted { trigger, session } => {
            LocalDaemonResponse::AgentTriggerDeleted {
                trigger: redact_trigger(trigger, &session),
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::AgentTriggerTranscript { mut page } if reader.for_agent => {
            page.ingress_id.clear();
            LocalDaemonResponse::AgentTriggerTranscript { page }
        }
        LocalDaemonResponse::TriggerDeliveryResent { session } => {
            LocalDaemonResponse::TriggerDeliveryResent {
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::SessionCreated { session, agent, .. } => {
            LocalDaemonResponse::SessionCreated {
                session: redact_session(session)?,
                agent,
                event_subscription_error: None,
            }
        }
        LocalDaemonResponse::RoomPinned { session } => LocalDaemonResponse::RoomPinned {
            session: redact_session(session)?,
        },
        LocalDaemonResponse::SessionResolved { session } => LocalDaemonResponse::SessionResolved {
            session: redact_session(session)?,
        },
        LocalDaemonResponse::SessionState {
            room_workflows: _,
            viewer_owns_room: _,
            session,
            agent_activity,
            agent_activity_revision,
            processes,
            jobs,
        } => {
            let room_workflows =
                crate::runtime::projection::RoomWorkflowInventory::project_with_history(
                    &session,
                    caller_user_id,
                    workflow_history,
                )?;
            // Filter processes and jobs before redacting `session`: redaction drops
            // sub-agents from `session.agents()`, while visible sub-agents' held
            // commands and jobs stay visible to viewers who can see them in the tree.
            let processes = processes
                .into_iter()
                .filter(|process| process.visible_to_user(&session, caller_user_id))
                .collect();
            let jobs = jobs
                .into_iter()
                .filter(|job| session.can_view_agent_work(caller_user_id, &job.agent_id))
                .collect();
            let viewer_owns_room = session.owner_user_id() == caller_user_id;
            let session = redact_session(session)?;
            LocalDaemonResponse::SessionState {
                room_workflows,
                viewer_owns_room,
                agent_activity: redact_agent_activity_for_session(
                    agent_activity,
                    &session,
                    caller_user_id,
                ),
                agent_activity_revision,
                processes,
                jobs,
                session: session.without_room_workflow_details(),
            }
        }
        LocalDaemonResponse::MetaagentTaskUpdated { session, task } => {
            let session = redact_session(session)?;
            let task = task.filter(|task| {
                session
                    .metaagent_tasks()
                    .iter()
                    .any(|visible| visible.task_id() == task.task_id())
            });
            LocalDaemonResponse::MetaagentTaskUpdated { session, task }
        }
        LocalDaemonResponse::SessionsListed { sessions } => LocalDaemonResponse::SessionsListed {
            sessions: sessions
                .into_iter()
                .map(redact_session)
                .collect::<Result<Vec<_>, DaemonError>>()?,
        },
        LocalDaemonResponse::SessionInviteCreated { invite, session } => {
            LocalDaemonResponse::SessionInviteCreated {
                invite,
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::SessionInviteJoined { member, session } => {
            LocalDaemonResponse::SessionInviteJoined {
                member,
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::SessionInviteRevoked { invite, session } => {
            LocalDaemonResponse::SessionInviteRevoked {
                invite,
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::WorkspaceLinkCreated { link, session } => {
            LocalDaemonResponse::WorkspaceLinkCreated {
                link,
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::WorkspaceLinkAttached {
            link,
            attachment,
            session,
        } => LocalDaemonResponse::WorkspaceLinkAttached {
            link,
            attachment,
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkspaceLinkDetached {
            link,
            detached,
            session,
        } => LocalDaemonResponse::WorkspaceLinkDetached {
            link,
            detached,
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkspaceLiveSyncModeUpdated { session, effects } => {
            LocalDaemonResponse::WorkspaceLiveSyncModeUpdated {
                session: redact_session(session)?,
                effects,
            }
        }
        LocalDaemonResponse::SessionConfigUpdated { config, session } => {
            LocalDaemonResponse::SessionConfigUpdated {
                config,
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::AgentConfigUpdated {
            agent,
            session,
            applies,
        } => LocalDaemonResponse::AgentConfigUpdated {
            agent: agent.without_inactive_usage_limit_stop(),
            session: redact_session(session)?,
            applies,
        },
        LocalDaemonResponse::AgentProfileUpdated {
            agent,
            session,
            applies,
        } => LocalDaemonResponse::AgentProfileUpdated {
            agent: agent.without_inactive_usage_limit_stop(),
            session: redact_session(session)?,
            applies,
        },
        LocalDaemonResponse::AgentAliased { agent, session } => LocalDaemonResponse::AgentAliased {
            agent,
            session: redact_session(session)?,
        },
        LocalDaemonResponse::SessionEnded { session } => LocalDaemonResponse::SessionEnded {
            session: redact_session(session)?,
        },
        LocalDaemonResponse::SessionDeleted { session } => LocalDaemonResponse::SessionDeleted {
            session: redact_session(session)?,
        },
        LocalDaemonResponse::SessionAliased { session } => LocalDaemonResponse::SessionAliased {
            session: redact_session(session)?,
        },
        LocalDaemonResponse::RoomSetupUpdated { session } => {
            LocalDaemonResponse::RoomSetupUpdated {
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::AgentsListed { agents } => LocalDaemonResponse::AgentsListed {
            agents: agents
                .into_iter()
                .filter(|agent| {
                    agent.owner_user_id() == caller_user_id
                        || agent.owner_user_id() == authenticated_user_id
                })
                .map(crate::agent::AgentInstance::without_inactive_usage_limit_stop)
                .collect(),
        },
        LocalDaemonResponse::ProviderRun { provider_run } => {
            if !provider_run.owned_by(caller_user_id)
                && !provider_run.owned_by(authenticated_user_id)
            {
                return Err(DaemonError::OwnershipAccessDenied {
                    user_id: caller_user_id.to_string(),
                    owner_user_id: provider_run.owner_user_id().to_string(),
                    resource: format!("provider run `{}`", provider_run.id()),
                    operation: "read provider run",
                });
            }
            LocalDaemonResponse::ProviderRun { provider_run }
        }
        LocalDaemonResponse::ProviderProcessesListed { processes } => {
            LocalDaemonResponse::ProviderProcessesListed {
                processes: provider_processes_visible_to_user_from_projection(
                    processes,
                    provider_run_projection,
                    caller_user_id,
                ),
            }
        }
        LocalDaemonResponse::ProviderProcessesTornDown { processes } => {
            LocalDaemonResponse::ProviderProcessesTornDown {
                processes: provider_processes_visible_to_user_from_projection(
                    processes,
                    provider_run_projection,
                    caller_user_id,
                ),
            }
        }
        LocalDaemonResponse::WorkflowCreated { workflow, session } => {
            LocalDaemonResponse::WorkflowCreated {
                workflow: workflow.redacted_for_user(caller_user_id),
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::WorkflowCodeApplied { result, session } => {
            LocalDaemonResponse::WorkflowCodeApplied {
                result,
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::WorkflowCodeRun { result, session } => {
            LocalDaemonResponse::WorkflowCodeRun {
                result,
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::WorkflowDesignOpAccepted { session, event } => {
            LocalDaemonResponse::WorkflowDesignOpAccepted {
                session: redact_session(session)?,
                event,
            }
        }
        LocalDaemonResponse::WorkflowAliased { workflow, session } => {
            LocalDaemonResponse::WorkflowAliased {
                workflow: workflow.redacted_for_user(caller_user_id),
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::WorkflowResponsibleSet { workflow, session } => {
            LocalDaemonResponse::WorkflowResponsibleSet {
                workflow: workflow.redacted_for_user(caller_user_id),
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::WorkflowRunAttentionCleared { run, session } => {
            let workflow = session.workflow(run.workflow_id()).cloned();
            let run = run.redacted_for_user(workflow.as_ref(), caller_user_id);
            LocalDaemonResponse::WorkflowRunAttentionCleared {
                run,
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::WorkflowsListed { workflows } => {
            LocalDaemonResponse::WorkflowsListed {
                workflows: workflows
                    .into_iter()
                    .map(|workflow| workflow.redacted_for_user(caller_user_id))
                    .collect(),
            }
        }
        LocalDaemonResponse::WorkflowResolved { workflow } => {
            LocalDaemonResponse::WorkflowResolved {
                workflow: workflow.redacted_for_user(caller_user_id),
            }
        }
        LocalDaemonResponse::WorkflowPublicationCreated {
            publication,
            session,
        } => LocalDaemonResponse::WorkflowPublicationCreated {
            publication,
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowPublicationDisabled {
            publication,
            session,
        } => LocalDaemonResponse::WorkflowPublicationDisabled {
            publication,
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowPublicationMaterialized {
            publication_id,
            session,
            agent_id_map,
        } => LocalDaemonResponse::WorkflowPublicationMaterialized {
            publication_id,
            session: redact_session(session)?,
            agent_id_map,
        },
        LocalDaemonResponse::WorkflowEndpointCreated {
            endpoint,
            workflow,
            session,
        } => LocalDaemonResponse::WorkflowEndpointCreated {
            endpoint,
            workflow: workflow.redacted_for_user(caller_user_id),
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowEndpointAliased {
            endpoint,
            workflow,
            session,
        } => LocalDaemonResponse::WorkflowEndpointAliased {
            endpoint,
            workflow: workflow.redacted_for_user(caller_user_id),
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowEndpointBound {
            endpoint,
            workflow,
            session,
        } => LocalDaemonResponse::WorkflowEndpointBound {
            endpoint,
            workflow: workflow.redacted_for_user(caller_user_id),
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowNodeAdded {
            node,
            workflow,
            session,
        } => LocalDaemonResponse::WorkflowNodeAdded {
            node: node.redacted_for_user(caller_user_id),
            workflow: workflow.redacted_for_user(caller_user_id),
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowNodeRemoved {
            node,
            workflow,
            session,
        } => LocalDaemonResponse::WorkflowNodeRemoved {
            node: node.redacted_for_user(caller_user_id),
            workflow: workflow.redacted_for_user(caller_user_id),
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowNodeInstructionsUpdated {
            node,
            workflow,
            session,
        } => LocalDaemonResponse::WorkflowNodeInstructionsUpdated {
            node: node.redacted_for_user(caller_user_id),
            workflow: workflow.redacted_for_user(caller_user_id),
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowNodeCanCompleteRunUpdated {
            node,
            workflow,
            session,
        } => LocalDaemonResponse::WorkflowNodeCanCompleteRunUpdated {
            node: node.redacted_for_user(caller_user_id),
            workflow: workflow.redacted_for_user(caller_user_id),
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowNodeCanEmitIntermediateOutputUpdated {
            node,
            workflow,
            session,
        } => LocalDaemonResponse::WorkflowNodeCanEmitIntermediateOutputUpdated {
            node: node.redacted_for_user(caller_user_id),
            workflow: workflow.redacted_for_user(caller_user_id),
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowNodeWaitForAllInputsUpdated {
            node,
            workflow,
            session,
        } => LocalDaemonResponse::WorkflowNodeWaitForAllInputsUpdated {
            node: node.redacted_for_user(caller_user_id),
            workflow: workflow.redacted_for_user(caller_user_id),
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowNodeIntermediateOutputSchemaUpdated {
            node,
            workflow,
            session,
        } => LocalDaemonResponse::WorkflowNodeIntermediateOutputSchemaUpdated {
            node: node.redacted_for_user(caller_user_id),
            workflow: workflow.redacted_for_user(caller_user_id),
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowNodeMaxTurnsUpdated {
            node,
            workflow,
            session,
        } => LocalDaemonResponse::WorkflowNodeMaxTurnsUpdated {
            node: node.redacted_for_user(caller_user_id),
            workflow: workflow.redacted_for_user(caller_user_id),
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowEdgeAdded {
            edge,
            workflow,
            session,
        } => LocalDaemonResponse::WorkflowEdgeAdded {
            edge,
            workflow: workflow.redacted_for_user(caller_user_id),
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowEdgeRemoved {
            edge,
            workflow,
            session,
        } => LocalDaemonResponse::WorkflowEdgeRemoved {
            edge,
            workflow: workflow.redacted_for_user(caller_user_id),
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowCanvasLayoutUpdated {
            layout,
            workflow,
            session,
        } => LocalDaemonResponse::WorkflowCanvasLayoutUpdated {
            layout,
            workflow: workflow.redacted_for_user(caller_user_id),
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowRunInvoked {
            workflow_run,
            workflow,
            endpoint,
            session,
        } => LocalDaemonResponse::WorkflowRunInvoked {
            workflow_run: workflow_run.redacted_for_user(Some(&workflow), caller_user_id),
            workflow: workflow.redacted_for_user(caller_user_id),
            endpoint,
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowPromptEnqueued {
            queued_prompt,
            workflow,
            endpoint,
            session,
        } => LocalDaemonResponse::WorkflowPromptEnqueued {
            queued_prompt,
            workflow: workflow.redacted_for_user(caller_user_id),
            endpoint,
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowRunsListed {
            workflow_runs,
            next_cursor,
        } => LocalDaemonResponse::WorkflowRunsListed {
            workflow_runs: workflow_runs
                .into_iter()
                .filter_map(|run| {
                    let projected = workflow_run_context.map_or(Ok(None), |session| {
                        session.project_workflow_run_for_user(run, caller_user_id, workflow_history)
                    });
                    match projected {
                        Ok(Some(run)) => Some(Ok(run)),
                        Ok(None) => None,
                        Err(error) => Some(Err(error)),
                    }
                })
                .collect::<Result<Vec<_>, DaemonError>>()?,
            next_cursor,
        },
        LocalDaemonResponse::WorkflowRun { workflow_run } => LocalDaemonResponse::WorkflowRun {
            workflow_run: {
                let session = workflow_run_context.ok_or_else(|| {
                    DaemonError::MissingSessionCallerIdentity {
                        operation: "read workflow run".into(),
                    }
                })?;
                session
                    .project_workflow_run_for_user(workflow_run, caller_user_id, workflow_history)?
                    .ok_or_else(|| DaemonError::OwnershipAccessDenied {
                        user_id: caller_user_id.into(),
                        owner_user_id: session.owner_user_id().into(),
                        resource: "workflow run".into(),
                        operation: "read workflow run",
                    })?
            },
        },
        LocalDaemonResponse::WorkflowRunCancelled {
            workflow_run,
            session,
        } => {
            let redacted_run = {
                let workflow = session
                    .workflows()
                    .iter()
                    .find(|workflow| workflow.id() == workflow_run.workflow_id());
                workflow_run.redacted_for_user(workflow, caller_user_id)
            };
            LocalDaemonResponse::WorkflowRunCancelled {
                workflow_run: redacted_run,
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::WorkflowRunPaused {
            workflow_run,
            session,
        } => {
            let redacted_run = {
                let workflow = session
                    .workflows()
                    .iter()
                    .find(|workflow| workflow.id() == workflow_run.workflow_id());
                workflow_run.redacted_for_user(workflow, caller_user_id)
            };
            LocalDaemonResponse::WorkflowRunPaused {
                workflow_run: redacted_run,
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::WorkflowRunResumed {
            workflow_run,
            session,
        } => {
            let redacted_run = {
                let workflow = session
                    .workflows()
                    .iter()
                    .find(|workflow| workflow.id() == workflow_run.workflow_id());
                workflow_run.redacted_for_user(workflow, caller_user_id)
            };
            LocalDaemonResponse::WorkflowRunResumed {
                workflow_run: redacted_run,
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::WorkflowFlushContextUpdated { workflow, session } => {
            LocalDaemonResponse::WorkflowFlushContextUpdated {
                workflow: workflow.redacted_for_user(caller_user_id),
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::WorkflowRunOutputSchemaUpdated { workflow, session } => {
            LocalDaemonResponse::WorkflowRunOutputSchemaUpdated {
                workflow: workflow.redacted_for_user(caller_user_id),
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::WorkflowPromptQueueCreated { queue, session } => {
            LocalDaemonResponse::WorkflowPromptQueueCreated {
                queue,
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::WorkflowPromptQueueUpdated { queue, session } => {
            LocalDaemonResponse::WorkflowPromptQueueUpdated {
                queue,
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::WorkflowPromptQueueRemoved { queue, session } => {
            LocalDaemonResponse::WorkflowPromptQueueRemoved {
                queue,
                session: redact_session(session)?,
            }
        }
        LocalDaemonResponse::QueuedWorkflowPromptUpdated {
            queued_prompt,
            session,
        } => LocalDaemonResponse::QueuedWorkflowPromptUpdated {
            queued_prompt,
            session: redact_session(session)?,
        },
        LocalDaemonResponse::QueuedWorkflowPromptRemoved {
            queued_prompt,
            session,
        } => LocalDaemonResponse::QueuedWorkflowPromptRemoved {
            queued_prompt,
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowPromptQueueCleared {
            queued_prompts,
            session,
        } => LocalDaemonResponse::WorkflowPromptQueueCleared {
            queued_prompts,
            session: redact_session(session)?,
        },
        LocalDaemonResponse::WorkflowTurnAcknowledged {
            workflow_run,
            session,
        } => {
            let redacted_run = {
                let workflow = session
                    .workflows()
                    .iter()
                    .find(|workflow| workflow.id() == workflow_run.workflow_id());
                workflow_run.redacted_for_user(workflow, caller_user_id)
            };
            LocalDaemonResponse::WorkflowTurnAcknowledged {
                workflow_run: redacted_run,
                session: redact_session(session)?,
            }
        }
        mut other => {
            for session in sessions_without_an_arm(&mut other) {
                let user_id = reader.room_members.map_or_else(
                    || caller_user_id.to_owned(),
                    |members| {
                        members
                            .room_member_user_id_in(session.owner_user_id(), authenticated_user_id)
                    },
                );
                *session = redact_session_for(session.clone(), &user_id)?;
            }
            other
        }
    };
    if let Some(caller_room) = reader.guest_room_scope.as_deref() {
        guest_turn_response::redact_guest_turn_response(redacted, caller_room)
    } else {
        Ok(redacted)
    }
}

/// The Rooms in the answers that need nothing but `redact_session`. Every answer that carries a
/// Room stands here or has its own arm above; the test
/// `every_answer_that_carries_a_room_is_redacted` reads the list of answers.
fn sessions_without_an_arm(response: &mut LocalDaemonResponse) -> Vec<&mut RuntimeSession> {
    match response {
        LocalDaemonResponse::ProjectArchived { sessions, .. }
        | LocalDaemonResponse::ProjectDeleted { sessions, .. }
        | LocalDaemonResponse::ProjectRestored { sessions, .. }
        | LocalDaemonResponse::KernelDeleted {
            deleted_sessions: sessions,
            ..
        } => sessions.iter_mut().collect(),
        LocalDaemonResponse::SessionRestored { session }
        | LocalDaemonResponse::ExternalProviderSessionImported { session, .. }
        | LocalDaemonResponse::ExternalProviderAgentImported { session, .. }
        | LocalDaemonResponse::AgentForked { session, .. }
        | LocalDaemonResponse::AgentHidden { session, .. }
        | LocalDaemonResponse::AgentWorkflowCreated { session, .. }
        | LocalDaemonResponse::WorkflowRegistryEntryLoaded { session, .. }
        | LocalDaemonResponse::WorkflowRegistryEntryRun { session, .. }
        | LocalDaemonResponse::WorkflowCodeSourceBound { session, .. }
        | LocalDaemonResponse::WorkflowCodeSourceRebuilt { session, .. }
        | LocalDaemonResponse::WorkflowCodeSourceUpdated { session, .. }
        | LocalDaemonResponse::WorkflowWatchdogCreated { session, .. }
        | LocalDaemonResponse::WorkflowWatchdogUpdated { session, .. }
        | LocalDaemonResponse::WorkflowWatchdogRemoved { session, .. }
        | LocalDaemonResponse::WorkflowScheduleCreated { session, .. }
        | LocalDaemonResponse::WorkflowScheduleUpdated { session, .. }
        | LocalDaemonResponse::WorkflowScheduleRemoved { session, .. } => vec![session],
        _ => Vec::new(),
    }
}

#[cfg(test)]
fn redact_response_for_user(
    response: LocalDaemonResponse,
    caller_user_id: &str,
    authenticated_user_id: &str,
    provider_run_projection: &ProviderRunProjectionStore,
    workflow_run_context: Option<&RuntimeSession>,
    workflow_history: Option<&crate::durable_state::DurableKernelStateStore>,
) -> Result<LocalDaemonResponse, DaemonError> {
    redact_response_for_caller(
        response,
        caller_user_id,
        authenticated_user_id,
        AnswerReader::default(),
        provider_run_projection,
        workflow_run_context,
        workflow_history,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{
        RuntimeSession, WorkflowDefinition, WorkflowEndpointDefinition, WorkflowNodeDefinition,
        WorkflowRun, WorkflowRunStatus,
    };

    fn workflow_run_redaction_fixture() -> (RuntimeSession, WorkflowRun, WorkflowRun) {
        let mut session = RuntimeSession::new(
            "session-redaction",
            crate::session::ProjectId::test(),
            None,
            "workspace-redaction",
            "worktree-redaction",
            "machine-redaction",
            "daemon-redaction",
        );
        session.add_member("owner", None, crate::session::CollaborationLevel::Full);
        session.add_member(
            "collaborator",
            None,
            crate::session::CollaborationLevel::Transparent,
        );
        let mut workflow = WorkflowDefinition::new("workflow-redaction", None);
        let mut node = WorkflowNodeDefinition::new("node-redaction", "agent-redaction");
        node.set_owner_user_id("owner");
        workflow.add_node(node);
        let mut endpoint =
            WorkflowEndpointDefinition::new("endpoint-redaction", None, "node-redaction");
        endpoint.set_owner_user_id("owner");
        workflow.add_endpoint(endpoint);
        session.create_workflow(workflow);

        let active = WorkflowRun::new(
            "run-active",
            "workflow-redaction",
            "endpoint-redaction",
            "node-redaction",
            Some("active private prompt".to_string()),
            None,
            Vec::new(),
            Vec::new(),
        );
        let mut archived = WorkflowRun::new(
            "run-archived",
            "workflow-redaction",
            "endpoint-redaction",
            "node-redaction",
            Some("archived private prompt".to_string()),
            None,
            Vec::new(),
            Vec::new(),
        );
        archived.set_status(WorkflowRunStatus::Completed);
        // These transparent-read fixtures have immutable agent provenance. Legacy
        // autonomous history needs the configured durable authority instead.
        (
            session,
            active.with_creator(Some("agent-redaction".into())),
            archived.with_creator(Some("agent-redaction".into())),
        )
    }

    fn redacted_runs_for(
        caller_user_id: &str,
        response: LocalDaemonResponse,
        session: &RuntimeSession,
    ) -> LocalDaemonResponse {
        redact_response_for_user(
            response,
            caller_user_id,
            caller_user_id,
            &ProviderRunProjectionStore::default(),
            Some(session),
            None,
        )
        .expect("workflow run response should redact")
    }

    #[test]
    fn full_collaborator_session_projection_omits_unreadable_active_provider_run() {
        let mut session = RuntimeSession::new(
            "session-provider-visibility",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "daemon",
        );
        session.set_owner_user_id("local");
        session.add_member(
            "collaborator",
            None,
            crate::session::CollaborationLevel::Full,
        );
        let run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
            "owner-run",
            session.id().to_string(),
            None,
            "codex".to_string(),
        );
        session.set_active_provider_run(Some(run.id().to_string()));
        let projection = ProviderRunProjectionStore::default();
        projection.update(run);
        for (caller, expected) in [("local", Some("owner-run")), ("collaborator", None)] {
            let response = redact_response_for_user(
                LocalDaemonResponse::SessionResolved {
                    session: session.clone(),
                },
                caller,
                caller,
                &projection,
                None,
                None,
            )
            .unwrap();
            let LocalDaemonResponse::SessionResolved { session: projected } = response else {
                panic!("unexpected response");
            };
            assert_eq!(projected.active_provider_run_id(), expected);
        }
        assert_eq!(session.active_provider_run_id(), Some("owner-run"));
    }

    #[test]
    fn workflow_run_list_preserves_authorized_owner_and_transparent_inputs() {
        let (session, active, archived) = workflow_run_redaction_fixture();
        for caller in ["owner", "collaborator"] {
            let response = redacted_runs_for(
                caller,
                LocalDaemonResponse::WorkflowRunsListed {
                    workflow_runs: vec![active.clone(), archived.clone()],
                    next_cursor: Some("cursor-1".to_string()),
                },
                &session,
            );
            let LocalDaemonResponse::WorkflowRunsListed {
                workflow_runs,
                next_cursor,
            } = response
            else {
                panic!("unexpected response")
            };
            assert_eq!(next_cursor.as_deref(), Some("cursor-1"));
            assert_eq!(workflow_runs.len(), 2);
            assert!(workflow_runs[0].invocation_prompt().is_some());
            assert!(workflow_runs[1].invocation_prompt().is_some());
        }
    }

    #[test]
    fn workflow_run_get_preserves_authorized_owner_and_transparent_inputs() {
        let (session, active, archived) = workflow_run_redaction_fixture();
        for run in [active, archived] {
            for caller in ["owner", "collaborator"] {
                let response = redacted_runs_for(
                    caller,
                    LocalDaemonResponse::WorkflowRun {
                        workflow_run: run.clone(),
                    },
                    &session,
                );
                let LocalDaemonResponse::WorkflowRun { workflow_run } = response else {
                    panic!("unexpected response")
                };
                assert!(workflow_run.invocation_prompt().is_some());
            }
        }
    }
    // MP-08 / MP-10 / MP-11: neither archived nor active foreign reads bypass private membership.
    #[test]
    fn private_workflow_read_responses_exclude_unproven_history() {
        let (session, active, archived) = workflow_run_redaction_fixture();
        let mut wire = serde_json::to_value(&session).unwrap();
        for member in wire["members"].as_array_mut().unwrap() {
            member["collaboration_level"] = serde_json::json!("private");
        }
        let session: RuntimeSession = serde_json::from_value(wire).unwrap();
        let response = redacted_runs_for(
            "collaborator",
            LocalDaemonResponse::WorkflowRunsListed {
                workflow_runs: vec![active.clone(), archived.clone()],
                next_cursor: None,
            },
            &session,
        );
        let LocalDaemonResponse::WorkflowRunsListed { workflow_runs, .. } = response else {
            panic!("list response")
        };
        assert!(workflow_runs.is_empty());
        for run in [active, archived] {
            assert!(redact_response_for_user(
                LocalDaemonResponse::WorkflowRun { workflow_run: run },
                "collaborator",
                "collaborator",
                &ProviderRunProjectionStore::default(),
                Some(&session),
                None
            )
            .is_err());
        }
    }

    /// A room where one user's agent has a trigger and an unconfirmed firing
    /// whose prompt text must stay private to its owner.
    fn session_with_a_private_trigger_firing() -> RuntimeSession {
        use crate::agent::{AgentInstance, GridPosition};
        use crate::session::{
            AgentTrigger, AgentTriggerBusyPolicy, AgentTriggerRepeat, PromptOrigin,
            TriggerDelivery, DEFAULT_LOCAL_USER_ID,
        };
        let mut session = RuntimeSession::new(
            "session-private-trigger",
            crate::session::ProjectId::test(),
            None,
            "workspace-private-trigger",
            "worktree-private-trigger",
            "machine-private-trigger",
            "daemon-private-trigger",
        );
        session.set_agents(vec![AgentInstance::new(
            "agent",
            "agent",
            "session-private-trigger",
            None,
            "codex",
            None,
            None,
            None,
            GridPosition::new(0, 0, 1, 1),
        )]);
        session.add_agent_trigger(
            AgentTrigger::schedule(
                "trigger",
                "agent",
                DEFAULT_LOCAL_USER_ID,
                crate::session::AgentSchedule::interval(60, AgentTriggerRepeat::Every),
                AgentTriggerBusyPolicy::Queue,
                "the owner's private prompt",
                1,
            )
            .expect("schedule should be valid"),
        );
        session.note_unconfirmed_trigger_delivery(TriggerDelivery::not_confirmed(
            "prompt",
            "trigger",
            "agent",
            PromptOrigin::Schedule,
            "the owner's private prompt",
            AgentTriggerBusyPolicy::Queue,
            1,
        ));
        session
    }

    fn session_state_response() -> LocalDaemonResponse {
        let session = session_with_a_private_trigger_firing();
        LocalDaemonResponse::SessionState {
            room_workflows:
                crate::runtime::projection::RoomWorkflowInventory::project_with_history(
                    &session, "member", None,
                )
                .expect("workflow inventory should project"),
            viewer_owns_room: false,
            session,
            agent_activity: Default::default(),
            agent_activity_revision: 0,
            processes: Vec::new(),
            jobs: Vec::new(),
        }
    }

    fn assert_no_private_trigger_state(session: &RuntimeSession) {
        assert!(session.agent_triggers().is_empty(), "{session:?}");
        assert!(session.trigger_deliveries().is_empty(), "{session:?}");
        assert!(
            !serde_json::to_string(session)
                .unwrap()
                .contains("the owner's private prompt"),
            "another user's trigger prompt must not reach a collaborator"
        );
    }

    #[test]
    fn session_state_hides_another_users_trigger_prompts() {
        let LocalDaemonResponse::SessionState { session, .. } = redact_response_for_user(
            session_state_response(),
            "member",
            "member",
            &ProviderRunProjectionStore::default(),
            None,
            None,
        )
        .expect("session state should redact") else {
            panic!("unexpected response")
        };
        assert_no_private_trigger_state(&session);
    }

    #[test]
    fn trigger_resend_reply_hides_another_users_trigger_prompts() {
        let LocalDaemonResponse::TriggerDeliveryResent { session } = redact_response_for_user(
            LocalDaemonResponse::TriggerDeliveryResent {
                session: session_with_a_private_trigger_firing(),
            },
            "member",
            "member",
            &ProviderRunProjectionStore::default(),
            None,
            None,
        )
        .expect("resend response should redact") else {
            panic!("unexpected response")
        };
        assert_no_private_trigger_state(&session);
    }

    #[test]
    fn trigger_replies_hide_the_session_trigger_prompts_of_other_users() {
        let session = session_with_a_private_trigger_firing();
        let trigger = session.agent_triggers()[0].clone();
        for response in [
            LocalDaemonResponse::AgentTriggerCreated {
                trigger: trigger.clone(),
                session: session.clone(),
            },
            LocalDaemonResponse::AgentTriggerUpdated {
                trigger: trigger.clone(),
                session: session.clone(),
            },
            LocalDaemonResponse::AgentTriggerDeleted {
                trigger: trigger.clone(),
                session: session.clone(),
            },
        ] {
            let (LocalDaemonResponse::AgentTriggerCreated { session, .. }
            | LocalDaemonResponse::AgentTriggerUpdated { session, .. }
            | LocalDaemonResponse::AgentTriggerDeleted { session, .. }) = redact_response_for_user(
                response,
                "member",
                "member",
                &ProviderRunProjectionStore::default(),
                None,
                None,
            )
            .expect("trigger response should redact")
            else {
                panic!("unexpected response")
            };
            assert_no_private_trigger_state(&session);
        }
    }

    fn http_trigger(id: &str) -> crate::session::AgentTrigger {
        crate::session::AgentTrigger::http(
            id.into(),
            "agent",
            crate::session::DEFAULT_LOCAL_USER_ID,
            std::num::NonZeroU16::new(32125).unwrap(),
            crate::session::AgentHttpOptions::from_request(Default::default()).unwrap(),
            crate::session::AgentTriggerBusyPolicy::Queue,
            "prompt".into(),
            1,
        )
    }

    /// Row 2000: whoever has the address may prompt the agent through it.
    #[test]
    fn row2000_only_the_agents_owner_gets_the_key_of_an_address_and_no_agent_does() {
        use crate::session::CollaborationLevel::{Full, Transparent};
        let mut session = session_with_a_private_trigger_firing();
        session.add_member("watches", None, Transparent);
        session.add_member("works", None, Full);
        let trigger = http_trigger("hook");
        let key = trigger.address_key().unwrap().to_owned();
        assert!(!key.is_empty());
        session.add_agent_trigger(trigger.clone());
        let answers = [
            LocalDaemonResponse::AgentTriggerCreated {
                trigger: trigger.clone(),
                session: session.clone(),
            },
            LocalDaemonResponse::AgentTriggerUpdated {
                trigger: trigger.clone(),
                session: session.clone(),
            },
            LocalDaemonResponse::AgentTriggerDeleted {
                trigger,
                session: session.clone(),
            },
            LocalDaemonResponse::TriggerDeliveryResent {
                session: session.clone(),
            },
            LocalDaemonResponse::AgentHidden {
                agent: session.agents()[0].clone(),
                session: session.clone(),
            },
            LocalDaemonResponse::AgentForked {
                source_agent_id: "agent".into(),
                agent: session.agents()[0].clone(),
                provider_run:
                    crate::provider::RuntimeProviderRun::from_control_capability_inference(
                        "run",
                        session.id().into(),
                        Some("agent".into()),
                        "codex".into(),
                    )
                    .into(),
                session: session.clone(),
            },
            LocalDaemonResponse::WorkflowScheduleRemoved {
                schedule: crate::session::WorkflowScheduleDefinition::new(
                    "schedule",
                    "workflow",
                    "endpoint",
                    60,
                    "tick",
                    crate::session::WorkflowScheduleOverlapPolicy::Skip,
                    None,
                ),
                session: session.clone(),
            },
            LocalDaemonResponse::KernelDeleted {
                kernel_id: "kernel".into(),
                deleted_sessions: vec![session.clone()],
            },
        ];
        let owner = crate::session::DEFAULT_LOCAL_USER_ID;
        for (user, for_agent, gets_it) in [
            (owner, false, true),
            (owner, true, false),
            ("watches", false, false),
            ("works", false, false),
        ] {
            for answer in answers.clone() {
                let seen = redact_response_for_caller(
                    answer,
                    user,
                    user,
                    AnswerReader {
                        for_agent,
                        room_members: None,
                        guest_room_scope: None,
                    },
                    &ProviderRunProjectionStore::default(),
                    None,
                    None,
                )
                .expect("the answer should redact");
                let seen = serde_json::to_string(&seen).unwrap();
                assert!(seen.contains("\"hook\""), "{user} sees the trigger");
                assert_eq!(seen.contains(&key), gets_it, "{user}, agent {for_agent}");
            }
        }
    }

    /// An answer with several rooms, or to a request that names none, has no one room to take the
    /// caller's identity from. The enrolled owner owns what is stored as `local` in an older room.
    #[test]
    fn the_enrolled_owner_sees_their_own_agents_in_an_answer_with_an_older_room() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: "kernel-owner".into(),
            realm_id: "test-realm".into(),
            ..Default::default()
        });
        let members = DaemonConfigProjectionStore::new(config);
        let mut older = session_with_a_private_trigger_firing();
        let trigger = http_trigger("hook");
        let key = trigger.address_key().unwrap().to_owned();
        older.add_agent_trigger(trigger);
        let seen = |user: &str, reader: AnswerReader<'_>| {
            let LocalDaemonResponse::KernelDeleted {
                deleted_sessions, ..
            } = redact_response_for_caller(
                LocalDaemonResponse::KernelDeleted {
                    kernel_id: "kernel".into(),
                    deleted_sessions: vec![older.clone()],
                },
                user,
                user,
                reader,
                &ProviderRunProjectionStore::default(),
                None,
                None,
            )
            .unwrap()
            else {
                panic!("the same answer")
            };
            let room = &deleted_sessions[0];
            (
                room.agents()
                    .iter()
                    .any(|agent| agent.visible_in_freeform()),
                serde_json::to_string(room).unwrap().contains(&key),
            )
        };
        let room_members = Some(&members);
        let reader = |for_agent, room_members| AnswerReader {
            for_agent,
            room_members,
            guest_room_scope: None,
        };
        assert_eq!(
            seen("kernel-owner", reader(false, room_members)),
            (true, true)
        );
        assert_eq!(
            seen("kernel-owner", reader(true, room_members)),
            (true, false)
        );
        assert_eq!(
            seen("someone-else", reader(false, room_members)),
            (false, false)
        );
        assert_eq!(seen("kernel-owner", reader(false, None)), (false, false));
    }

    /// Row 2000 (found in review): an answer nobody listed went out with the whole Room in it.
    #[test]
    fn every_answer_that_carries_a_room_is_redacted() {
        let answers = include_str!("../../../base/src/local/api/types/response.rs");
        let answers = answers
            .split_once("pub enum LocalDaemonResponse {")
            .unwrap()
            .1;
        let redaction = include_str!("response_redaction.rs");
        let redaction = redaction.split_once("#[cfg(test)]").unwrap().0;
        let (mut answer, mut with_a_room) = ("", 0);
        for line in answers.lines().take_while(|line| *line != "}") {
            // An answer's name stands four spaces deep, its fields deeper or behind it.
            let named = line.strip_prefix("    ").unwrap_or_default();
            if named.starts_with(|c: char| c.is_ascii_uppercase()) {
                let end = named.find(|c: char| !c.is_ascii_alphanumeric());
                answer = &named[..end.unwrap_or(named.len())];
            }
            if line.contains("RuntimeSession") {
                with_a_room += 1;
                assert!(
                    redaction.contains(&format!("LocalDaemonResponse::{answer} {{")),
                    "{answer} carries a Room: give it to `sessions_without_an_arm`"
                );
            }
        }
        assert!(with_a_room > 70, "the list of answers was read");
    }

    #[test]
    fn the_owner_keeps_their_trigger_prompts_in_both_replies() {
        for response in [
            LocalDaemonResponse::TriggerDeliveryResent {
                session: session_with_a_private_trigger_firing(),
            },
            session_state_response(),
        ] {
            let (LocalDaemonResponse::TriggerDeliveryResent { session }
            | LocalDaemonResponse::SessionState { session, .. }) = redact_response_for_user(
                response,
                crate::session::DEFAULT_LOCAL_USER_ID,
                crate::session::DEFAULT_LOCAL_USER_ID,
                &ProviderRunProjectionStore::default(),
                None,
                None,
            )
            .expect("owner response should redact")
            else {
                panic!("unexpected response")
            };
            assert_eq!(session.agent_triggers().len(), 1);
            assert_eq!(session.trigger_deliveries().len(), 1);
        }
    }

    #[test]
    fn session_state_processes_and_jobs_follow_tree_and_freeform_visibility() {
        use crate::agent::AgentInstance;
        use crate::local::{JobPlacement, JobView};
        use crate::runtime::process_resources::{
            ProcessSample, SessionProcess, SessionProcessOwner, SessionProcessState, WaitReason,
            Waiting,
        };
        use crate::session::CollaborationLevel::{Full, Private, Transparent};

        let mut session = RuntimeSession::new(
            "row561-redaction",
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "tree",
            "machine",
            "kernel",
        );
        session.add_member("private-user", None, Private);
        session.add_member("transparent-user", None, Transparent);
        session.add_member("full-user", None, Full);

        let root = AgentInstance::new(
            "agent-root",
            "root",
            session.id(),
            None,
            "dev-stub",
            None,
            None,
            None,
            crate::agent::GridPosition::new(0, 0, 1, 1),
        );
        let mut sub = AgentInstance::new(
            "agent-sub",
            "sub",
            session.id(),
            None,
            "dev-stub",
            None,
            None,
            None,
            crate::agent::GridPosition::new(0, 0, 1, 1),
        );
        sub.set_parent_agent(Some(crate::agent::AgentRef::local("agent-root")));
        let mut archived_sub = AgentInstance::new(
            "agent-archived-sub",
            "archived-sub",
            session.id(),
            None,
            "dev-stub",
            None,
            None,
            None,
            crate::agent::GridPosition::new(0, 0, 1, 1),
        );
        archived_sub.set_parent_agent(Some(crate::agent::AgentRef::local("agent-root")));
        archived_sub.set_archived(true);
        let workflow_hidden = root.clone().materialized_for_workflow_runtime(
            "agent-wf-hidden",
            "wf-hidden",
            session.id(),
            "tree",
        );
        session.set_agents(vec![root, sub, archived_sub, workflow_hidden]);

        let held_process = |owner: SessionProcessOwner, id: &str| SessionProcess {
            owner,
            process: ProcessSample {
                process_id: id.into(),
                pid: 0,
                command: "/bin/sleep 120".into(),
                resident_set_bytes: 0,
                cpu_millis: 0,
                disk_io_bytes: None,
                disk_written_bytes: None,
                deleted_open_bytes: 0,
                outlived: false,
                sampled_at_ms: 100,
                age_ms: 10,
            },
            state: SessionProcessState::Held(Waiting {
                reason: WaitReason::Memory,
                position: 1,
                need_bytes: 1 << 30,
                free_bytes: 0,
                command_line: "/bin/sleep 120".into(),
                cwd: None,
                since_ms: 90,
            }),
            remote_available: false,
            remote_refusal: None,
            estimate: None,
            placement: None,
        };
        let job_view = |agent_id: &str, job_id: &str| JobView {
            job_id: job_id.into(),
            agent_id: agent_id.into(),
            command: "/bin/sleep 120".into(),
            state: "queued".into(),
            placement: JobPlacement::Local,
            started_at_ms: 90,
            machine_label: None,
            address: None,
            class_id: None,
            rate_per_minute: None,
            estimate_micros: None,
            deleted: false,
            result: None,
            read_error: None,
        };

        let response = LocalDaemonResponse::SessionState {
            room_workflows: crate::runtime::projection::RoomWorkflowInventory::project(
                &session,
                crate::session::DEFAULT_LOCAL_USER_ID,
            ),
            viewer_owns_room: false,
            session: session.clone(),
            agent_activity: Default::default(),
            agent_activity_revision: 1,
            processes: vec![
                held_process(SessionProcessOwner::Agent("agent-sub".into()), "job-sub"),
                held_process(
                    SessionProcessOwner::Agent("agent-archived-sub".into()),
                    "job-archived",
                ),
                held_process(
                    SessionProcessOwner::Agent("agent-wf-hidden".into()),
                    "job-wf",
                ),
                held_process(SessionProcessOwner::Terminal("term-1".into()), "term-proc"),
            ],
            jobs: vec![
                job_view("agent-sub", "job-sub"),
                job_view("agent-archived-sub", "job-archived"),
                job_view("agent-wf-hidden", "job-wf"),
            ],
        };

        for viewer in [
            crate::session::DEFAULT_LOCAL_USER_ID,
            "full-user",
            "transparent-user",
        ] {
            let LocalDaemonResponse::SessionState {
                session,
                processes,
                jobs,
                ..
            } = redact_response_for_user(
                response.clone(),
                viewer,
                viewer,
                &ProviderRunProjectionStore::default(),
                None,
                None,
            )
            .expect("session state redacts")
            else {
                panic!("expected SessionState");
            };
            assert!(
                !session
                    .agents()
                    .iter()
                    .any(|agent| agent.id() == "agent-sub"),
                "{viewer}: sub-agent stays out of top-level session.agents()"
            );
            let proc_ids: Vec<&str> = processes
                .iter()
                .map(|row| row.process.process_id.as_str())
                .collect();
            let job_ids: Vec<&str> = jobs.iter().map(|job| job.job_id.as_str()).collect();
            assert_eq!(proc_ids, vec!["job-sub"], "{viewer}");
            assert_eq!(job_ids, vec!["job-sub"], "{viewer}");
        }

        let LocalDaemonResponse::SessionState {
            processes, jobs, ..
        } = redact_response_for_user(
            response,
            "private-user",
            "private-user",
            &ProviderRunProjectionStore::default(),
            None,
            None,
        )
        .expect("private session state redacts")
        else {
            panic!("expected SessionState");
        };
        assert!(
            processes.is_empty(),
            "private-user processes: {processes:?}"
        );
        assert!(jobs.is_empty(), "private-user jobs: {jobs:?}");
    }
}
