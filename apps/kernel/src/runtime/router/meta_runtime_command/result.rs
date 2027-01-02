// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::summary::*;
use super::*;

pub(super) fn meta_command_requires_task_plan(tokens: &[String]) -> bool {
    match tokens.first().map(String::as_str) {
        Some("prompt") => true,
        Some("agent") => matches!(tokens.get(1).map(String::as_str), Some("spawn")),
        Some("workflow") => matches!(
            tokens.get(1).map(String::as_str),
            Some("new")
                | Some("alias")
                | Some("archive")
                | Some("unarchive")
                | Some("delete")
                | Some("remove")
                | Some("node")
                | Some("endpoint")
                | Some("edge")
                | Some("run")
                | Some("cancel")
                | Some("resume")
        ),
        _ => false,
    }
}

pub(super) fn metaagent_active_task_plan_is_empty(
    session: &crate::session::RuntimeSession,
    metaagent: &crate::agent::AgentInstance,
) -> bool {
    session.metaagent_task(metaagent.id()).is_some_and(|task| {
        task.status() == crate::session::MetaagentTaskStatus::Active
            && task.plan_markdown().trim().is_empty()
    })
}

pub(super) fn meta_task_plan_required_error() -> DaemonError {
    meta_command_error(
        "active meta task has no plan; call `chariox.meta.update_plan` with a concise plan before delegating work through run_command",
    )
}

pub(super) fn meta_command_error(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "runtime_tool_meta.run_command",
        message: message.into(),
    }
}

pub(super) fn meta_command_failure_result(
    command: &str,
    error: impl std::borrow::Borrow<DaemonError>,
) -> RuntimeToolResult {
    RuntimeToolResult {
        ok: false,
        payload: serde_json::json!({
            "command": redacted_meta_command_for_payload(command),
            "error": crate::error::runtime_tool::message(error.borrow()),
        }),
    }
}

pub(super) fn meta_command_success_result(
    command: &str,
    response: &LocalDaemonResponse,
    session: &crate::session::RuntimeSession,
    metaagent: &crate::agent::AgentInstance,
    room_tools: bool,
) -> RuntimeToolResult {
    RuntimeToolResult {
        ok: true,
        payload: serde_json::json!({
            "command": redacted_meta_command_for_payload(command),
            "response": summarize_meta_command_response(response, session, metaagent, room_tools, command),
        }),
    }
}

pub(super) fn redacted_meta_command_for_payload(command: &str) -> String {
    let Ok(tokens) = crate::runtime::metaagent_command_registry::tokenize_command(command) else {
        return crate::transport::runtime_tools::phone_surfaces::redact_unparsed_command(command)
            .unwrap_or_else(|| command.to_string());
    };
    if let Some(redacted) = crate::transport::runtime_tools::phone_surfaces::redact_command(&tokens)
    {
        return redacted;
    }
    match (
        tokens.first().map(String::as_str),
        tokens.get(1).map(String::as_str),
    ) {
        (Some("credential" | "credentials"), Some("set" | "set-secret" | "delete-secret")) => {
            let credential_ref = tokens.get(2).map_or("<credential-ref>", String::as_str);
            format!(
                "{} {} {} <redacted-secret>",
                tokens[0], tokens[1], credential_ref
            )
        }
        _ => command.to_string(),
    }
}

pub(super) fn agent_settings_details(agent: &crate::agent::AgentInstance) -> serde_json::Value {
    serde_json::json!({
        "provider": agent.provider(),
        "model": agent.model(),
        "effort": agent.effort(),
        "account_profile": agent.provider_account_profile(),
        "mode": agent.execution_mode_override(),
        "permission": agent.permission_level_override(),
        "directory": agent.worktree_id(),
    })
}

fn summarize_agent_move_response(
    agent: &crate::agent::AgentInstance,
    completed_type: &str,
    to_local: bool,
) -> serde_json::Value {
    let (response_type, status) = match agent.agent_move().map(|move_status| &move_status.stage) {
        Some(crate::agent_move::AgentMoveStage::WaitingForTurn) => {
            ("AgentMoveQueued", "waiting_for_turn")
        }
        Some(crate::agent_move::AgentMoveStage::Moving) => ("AgentMoveInProgress", "moving"),
        Some(crate::agent_move::AgentMoveStage::Failed { .. }) => ("AgentMoveFailed", "failed"),
        None => (completed_type, "completed"),
    };
    let destination = if to_local {
        Some("local")
    } else {
        agent
            .agent_move()
            .and_then(|move_status| move_status.target_ref.as_deref())
            .or_else(|| {
                agent
                    .remote_execution()
                    .map(|remote| remote.worker_machine_id.as_str())
            })
    };
    serde_json::json!({
        "type": response_type,
        "status": status,
        "destination": destination,
        "agent_move": agent.agent_move(),
        "agent": summarize_meta_agent(agent),
    })
}

fn summarize_meta_command_response(
    response: &LocalDaemonResponse,
    session: &crate::session::RuntimeSession,
    metaagent: &crate::agent::AgentInstance,
    room_tools: bool,
    command: &str,
) -> serde_json::Value {
    match response {
        LocalDaemonResponse::AgentSpawned { agent, .. } => serde_json::json!({
            "type": "AgentSpawned",
            "agent": summarize_meta_agent(agent),
        }),
        LocalDaemonResponse::AgentMovedToRemote { agent } => {
            summarize_agent_move_response(agent, "AgentMovedToRemote", false)
        }
        LocalDaemonResponse::AgentMovedToLocal { agent } => {
            summarize_agent_move_response(agent, "AgentMovedToLocal", true)
        }
        LocalDaemonResponse::AgentMoveAborted { agent } => serde_json::json!({
            "type": "AgentMoveAborted",
            "status": "aborted",
            "agent_move": agent.agent_move(),
            "agent": summarize_meta_agent(agent),
        }),
        LocalDaemonResponse::AgentAliased { agent, .. } => serde_json::json!({
            "type": "AgentAliased",
            "agent": summarize_meta_agent(agent),
        }),
        LocalDaemonResponse::AgentProfileUpdated { agent, applies, .. }
        | LocalDaemonResponse::AgentConfigUpdated { agent, applies, .. } => serde_json::json!({
            "type": "AgentSettingsChanged",
            "agent": summarize_meta_agent(agent),
            "settings": agent_settings_details(agent),
            "pending": agent.pending_profile(),
            "status": match applies {
                crate::local::SettingsApplies::Now => "applied",
                crate::local::SettingsApplies::AtStepBoundary => "applied, continuing",
                crate::local::SettingsApplies::AtTurnEnd if agent.pending_profile().is_some() => "pending until this turn ends",
                crate::local::SettingsApplies::AtTurnEnd => "applied when this turn ends",
            },
        }),
        LocalDaemonResponse::SessionCreated { session, .. } => serde_json::json!({
            "type": "RoomCreated",
            "room": {"id": session.id(), "name": session.alias(), "project_id": session.project_id()},
        }),
        LocalDaemonResponse::SessionDeleted { session } => serde_json::json!({
            "type": "RoomDeleted",
            "room": {"id": session.id(), "name": session.alias()},
        }),
        LocalDaemonResponse::AgentDestroyed { agent } => serde_json::json!({
            "type": "AgentDestroyed",
            "agent": summarize_meta_agent(agent),
        }),
        LocalDaemonResponse::FinishedAgentsDeleted {
            dry_run,
            deleted,
            kept,
        } => serde_json::json!({
            "type": "FinishedAgentsDeleted",
            "dry_run": dry_run,
            "deleted": deleted,
            "kept": kept,
        }),
        LocalDaemonResponse::AgentFocused { agent } => serde_json::json!({
            "type": "AgentFocused",
            "agent": summarize_meta_agent(agent),
        }),
        LocalDaemonResponse::ProviderAccountCopyOffers {
            offers,
            unavailable_peers,
        } => {
            let mut payload = serde_json::json!({
                "type": "ProviderAccountCopyOffers",
                "offers": offers,
            });
            if !unavailable_peers.is_empty() {
                payload["unavailable_peers"] = serde_json::json!(unavailable_peers);
            }
            payload
        }
        LocalDaemonResponse::ProviderAccountCopied { receipt } => serde_json::json!({
            "type": "ProviderAccountCopied", "receipt": receipt,
        }),
        LocalDaemonResponse::ProviderAccountCopyWaiting { wait } => serde_json::json!({
            "type": "ProviderAccountCopyWaiting", "wait": wait,
        }),
        LocalDaemonResponse::AccountKernelsListed { kernels } => serde_json::json!({
            "type": "AccountKernelsListed",
            "kernels": kernels,
        }),
        LocalDaemonResponse::AccountKernelUnlinked {
            target_id,
            removed_at,
            undo_until,
        } => serde_json::json!({
            "type": "AccountKernelUnlinked",
            "target_id": target_id,
            "removed_at": removed_at,
            "undo_until": undo_until,
        }),
        LocalDaemonResponse::AccountKernelRemovalUndone { target_id } => serde_json::json!({
            "type": "AccountKernelRemovalUndone",
            "target_id": target_id,
        }),
        LocalDaemonResponse::AgentHidden { agent, .. } => serde_json::json!({
            "type": "AgentHidden",
            "agent": summarize_listed_agent(agent),
        }),
        LocalDaemonResponse::SubAgentsHidden {
            session_id,
            agent_id,
            hidden,
            affected_agent_ids,
        } => serde_json::json!({
            "type": "SubAgentsHidden",
            "session_id": session_id,
            "agent_id": agent_id,
            "hidden": hidden,
            "affected_agent_ids": affected_agent_ids,
        }),
        LocalDaemonResponse::AgentsListed { agents } => {
            // Only idle hidden agents (no active or queued prompt) are left out by default;
            // a hidden agent that is still working stays listed with `hidden: true`.
            // `agent list --hidden` brings idle hidden agents back into the list.
            let include_hidden =
                crate::runtime::metaagent_command_registry::tokenize_command(command)
                    .is_ok_and(|tokens| tokens.iter().any(|token| token == "--hidden"));
            serde_json::json!({
                "type": "AgentsListed",
                "agents": agents
                    .iter()
                    .filter(|agent| {
                        agent.session_id() == metaagent.session_id()
                            && (include_hidden
                                || !agent.hidden()
                                || session.has_prompt_work_for_agent(agent.id()))
                            && (room_tools || (!agent.is_metaagent() && agent.parent_agent_id() == Some(metaagent.id())))
                    })
                    .map(summarize_listed_agent)
                    .collect::<Vec<_>>(),
            })
        }
        LocalDaemonResponse::PromptCancelled { cancellation } => serde_json::json!({
            "type": "PromptCancelled",
            "cancellation": cancellation,
        }),
        LocalDaemonResponse::AgentDeadline { deadline } => serde_json::json!({
            "type": "AgentDeadline",
            "deadline": deadline,
        }),
        LocalDaemonResponse::ProviderUsageSnapshot { accounts } => serde_json::json!({
            "type": "ProviderUsageSnapshot",
            "accounts": accounts.iter().map(|account| serde_json::json!({
                "provider": account.provider,
                "profile_id": account.profile_id,
                "label": account.label,
                "auth_state": account.auth_state,
                "usage": account.usage,
                "summary": account.summary,
                "alert": account.alert,
            })).collect::<Vec<_>>(),
        }),
        LocalDaemonResponse::AgentUsageSnapshot { snapshot } => serde_json::json!({
            "type": "AgentUsageSnapshot",
            "snapshot": snapshot,
        }),
        LocalDaemonResponse::UsageAlertUpdated { rule } => serde_json::json!({
            "type": "UsageAlertUpdated",
            "rule": rule,
        }),
        LocalDaemonResponse::ProviderAccountProfilesListed { profiles, .. } => serde_json::json!({
            "type": "ProviderAccountProfilesListed",
            "profiles": profiles.iter().map(|profile| serde_json::json!({
                "provider": profile.provider,
                "profile_id": profile.profile_id,
                "label": profile.label,
                "is_default": profile.is_default,
                "auth_state": profile.auth_state,
                "identity_summary": profile.identity_summary,
                "plan": profile.plan,
                "claude_mode": profile.claude_mode,
                "pending_rename_peers": profile.pending_rename_peers,
            })).collect::<Vec<_>>(),
        }),
        LocalDaemonResponse::ProviderAccountProfile { profile } => serde_json::json!({
            "type": "ProviderAccountProfile",
            "profile": {
                "provider": profile.provider,
                "profile_id": profile.profile_id,
                "label": profile.label,
                "is_default": profile.is_default,
                "auth_state": profile.auth_state,
                "identity_summary": profile.identity_summary,
                "plan": profile.plan,
                "claude_mode": profile.claude_mode,
                "pending_rename_peers": profile.pending_rename_peers,
            },
        }),
        LocalDaemonResponse::ProviderAccountProfileRemoved { profile } => serde_json::json!({
            "type": "ProviderAccountProfileRemoved",
            "profile": {
                "provider": profile.provider,
                "profile_id": profile.profile_id,
                "label": profile.label,
                "auth_state": profile.auth_state,
            },
        }),
        LocalDaemonResponse::WorkflowCreated { workflow, .. } => serde_json::json!({
            "type": "WorkflowCreated",
            "workflow": summarize_meta_workflow(workflow),
        }),
        LocalDaemonResponse::WorkflowAliased { workflow, .. }
        | LocalDaemonResponse::WorkflowResponsibleSet { workflow, .. }
        | LocalDaemonResponse::WorkflowResolved { workflow } => serde_json::json!({
            "type": "Workflow",
            "workflow": summarize_meta_workflow(workflow),
        }),
        LocalDaemonResponse::WorkflowsListed { workflows } => serde_json::json!({
            "type": "WorkflowsListed",
            "workflows": workflows.iter().map(summarize_meta_workflow).collect::<Vec<_>>(),
        }),
        LocalDaemonResponse::WorkflowNodeAdded { node, workflow, .. } => serde_json::json!({
            "type": "WorkflowNodeAdded",
            "node": summarize_meta_workflow_node(node),
            "workflow": summarize_meta_workflow(workflow),
        }),
        LocalDaemonResponse::WorkflowNodeRemoved { node, workflow, .. } => serde_json::json!({
            "type": "WorkflowNodeRemoved",
            "node": summarize_meta_workflow_node(node),
            "workflow": summarize_meta_workflow(workflow),
        }),
        LocalDaemonResponse::WorkflowNodeInstructionsUpdated { node, workflow, .. } => {
            serde_json::json!({
                "type": "WorkflowNodeInstructionsUpdated",
                "node": summarize_meta_workflow_node(node),
                "workflow": summarize_meta_workflow(workflow),
            })
        }
        LocalDaemonResponse::WorkflowNodeCanCompleteRunUpdated { node, workflow, .. } => {
            serde_json::json!({
                "type": "WorkflowNodeCanCompleteRunUpdated",
                "node": summarize_meta_workflow_node(node),
                "workflow": summarize_meta_workflow(workflow),
            })
        }
        LocalDaemonResponse::WorkflowNodeCanEmitIntermediateOutputUpdated {
            node,
            workflow,
            ..
        } => serde_json::json!({
            "type": "WorkflowNodeCanEmitIntermediateOutputUpdated",
            "node": summarize_meta_workflow_node(node),
            "workflow": summarize_meta_workflow(workflow),
        }),
        LocalDaemonResponse::WorkflowNodeWaitForAllInputsUpdated { node, workflow, .. } => {
            serde_json::json!({
                "type": "WorkflowNodeWaitForAllInputsUpdated",
                "node": summarize_meta_workflow_node(node),
                "workflow": summarize_meta_workflow(workflow),
            })
        }
        LocalDaemonResponse::WorkflowNodeMaxTurnsUpdated { node, workflow, .. } => {
            serde_json::json!({
                "type": "WorkflowNodeMaxTurnsUpdated",
                "node": summarize_meta_workflow_node(node),
                "workflow": summarize_meta_workflow(workflow),
            })
        }
        LocalDaemonResponse::WorkflowEndpointCreated {
            endpoint, workflow, ..
        } => serde_json::json!({
            "type": "WorkflowEndpointCreated",
            "endpoint": summarize_meta_workflow_endpoint(endpoint),
            "workflow": summarize_meta_workflow(workflow),
        }),
        LocalDaemonResponse::WorkflowEndpointAliased {
            endpoint, workflow, ..
        } => serde_json::json!({
            "type": "WorkflowEndpointAliased",
            "endpoint": summarize_meta_workflow_endpoint(endpoint),
            "workflow": summarize_meta_workflow(workflow),
        }),
        LocalDaemonResponse::WorkflowEdgeAdded { edge, workflow, .. } => serde_json::json!({
            "type": "WorkflowEdgeAdded",
            "edge": summarize_meta_workflow_edge(edge),
            "workflow": summarize_meta_workflow(workflow),
        }),
        LocalDaemonResponse::WorkflowEdgeRemoved { edge, workflow, .. } => serde_json::json!({
            "type": "WorkflowEdgeRemoved",
            "edge": summarize_meta_workflow_edge(edge),
            "workflow": summarize_meta_workflow(workflow),
        }),
        LocalDaemonResponse::WorkflowRunInvoked {
            workflow_run,
            workflow,
            endpoint,
            ..
        } => serde_json::json!({
            "type": "WorkflowRunInvoked",
            "workflow_run": summarize_meta_workflow_run(workflow_run),
            "workflow": summarize_meta_workflow(workflow),
            "endpoint": summarize_meta_workflow_endpoint(endpoint),
        }),
        // A queued start names the run it becomes, so the starter can match the run's end.
        LocalDaemonResponse::WorkflowPromptEnqueued {
            queued_prompt,
            workflow,
            endpoint,
            ..
        } => serde_json::json!({
            "type": "WorkflowPromptEnqueued",
            "workflow_run_id": queued_prompt.workflow_run_id(),
            "queued_prompt_id": queued_prompt.id(),
            "queue_id": queued_prompt.queue_id(),
            "workflow": summarize_meta_workflow(workflow),
            "endpoint": summarize_meta_workflow_endpoint(endpoint),
        }),
        // Waiting invocations name their ids, so an agent can raise one with `workflow queue move`.
        LocalDaemonResponse::QueuedWorkflowPromptsListed { queued_prompts } => serde_json::json!({
            "type": "QueuedWorkflowPromptsListed",
            "queued_prompts": queued_prompts
                .iter()
                .map(summarize_meta_queued_prompt)
                .collect::<Vec<_>>(),
        }),
        LocalDaemonResponse::QueuedWorkflowPromptUpdated { queued_prompt, .. } => {
            serde_json::json!({
                "type": "QueuedWorkflowPromptUpdated",
                "queued_prompt": summarize_meta_queued_prompt(queued_prompt),
            })
        }
        LocalDaemonResponse::WorkflowRunsListed {
            workflow_runs,
            next_cursor,
        } => serde_json::json!({
            "type": "WorkflowRunsListed",
            "workflow_runs": workflow_runs
                .iter()
                .map(summarize_meta_workflow_run)
                .collect::<Vec<_>>(),
            "next_cursor": next_cursor,
        }),
        LocalDaemonResponse::WorkflowRun { workflow_run } => serde_json::json!({
            "type": "WorkflowRun",
            "workflow_run": summarize_meta_workflow_run(workflow_run),
        }),
        LocalDaemonResponse::WorkflowRunCancelled { workflow_run, .. } => serde_json::json!({
            "type": "WorkflowRunCancelled",
            "workflow_run": summarize_meta_workflow_run(workflow_run),
        }),
        LocalDaemonResponse::WorkflowRunPaused { workflow_run, .. } => serde_json::json!({
            "type": "WorkflowRunPaused",
            "workflow_run": summarize_meta_workflow_run(workflow_run),
        }),
        LocalDaemonResponse::WorkflowRunResumed { workflow_run, .. } => serde_json::json!({
            "type": "WorkflowRunResumed",
            "workflow_run": summarize_meta_workflow_run(workflow_run),
        }),
        LocalDaemonResponse::AgentTriggerCreated { trigger, .. } => serde_json::json!({
            "type": "AgentTriggerCreated",
            "trigger_id": trigger.id(),
            "source": match trigger.source() {
                crate::session::AgentTriggerSource::Notification { display_name, .. } => display_name.as_str(),
                _ => "",
            },
            "next_run_at_ms": matches!(trigger.source(), crate::session::AgentTriggerSource::Schedule { .. })
                .then(|| trigger.next_run_at_ms()),
        }),
        LocalDaemonResponse::AgentTriggerDeleted { trigger, .. } => serde_json::json!({
            "type": "AgentTriggerDeleted",
            "trigger_id": trigger.id(),
        }),
        LocalDaemonResponse::WorkflowDesignOpAccepted { event, .. } => serde_json::json!({
            "type": "WorkflowDesignOpAccepted",
            "op": &event.op,
        }),
        _ => serde_json::json!({
            "type": "CommandAccepted",
            "detail": "response omitted from metaagent tool output; inspect session_overview or a dedicated list command for current state",
        }),
    }
}
