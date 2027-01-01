use super::result::meta_command_error;
use super::spawn_args::{parse_deadline_after, parse_meta_agent_spawn_args};
use super::*;
use crate::local::{
    CheckProjectEnvironmentRequest, CreateSliceBackupRequest, GetProjectEnvironmentRequest,
    ImportProjectEnvironmentEntriesRequest, KernelConnectionClass,
    ListQueuedWorkflowPromptsRequest, ListSlicesRequest, MoveAgentToLocalRequest,
    MoveAgentToRemoteRequest, RestoreSliceBackupRequest, RunProjectEnvironmentSetupRequest,
    SliceStateSaveMode, SliceStateSaveRequest, SliceStateSaveScope, SliceStateStatusRequest,
    UpdateQueuedWorkflowPromptRequest,
};

pub(super) const PARENT_USAGE: &str = "usage: agent parent <agent-ref> <new-parent-ref|none>";
pub(super) const DEADLINE_USAGE: &str = "usage: agent deadline <agent-ref> <90s|30m|2h|1d|none> [--room <room>] | agent deadline get <agent-ref> [--room <room>]";

pub(super) fn deadline_edit_time(value: &str) -> Result<Option<u64>, DaemonError> {
    if value == "none" {
        return Ok(None);
    }
    let after = parse_deadline_after(value)?;
    let time = u64::try_from(after.as_millis())
        .ok()
        .and_then(|ms| crate::session::unix_epoch_ms().checked_add(ms))
        .filter(|time| *time <= i64::MAX as u64)
        .ok_or_else(|| meta_command_error("a deadline is a duration such as 90s, 30m, 2h or 1d"))?;
    Ok(Some(time))
}

pub(super) fn meta_agent_request(
    session: &crate::session::RuntimeSession,
    metaagent: &crate::agent::AgentInstance,
    args: &[String],
    agents: &[crate::agent::AgentInstance],
    room_tools: bool,
) -> Result<LocalDaemonRequest, DaemonError> {
    match args.first().map(String::as_str) {
        Some("list" | "ls") => Ok(LocalDaemonRequest::ListAgents(ListAgentsRequest {
            session_id: session.id().to_string(),
        })),
        Some("spawn") => {
            let spawn = parse_meta_agent_spawn_args(&args[1..], session)?;
            if spawn.slice_create.is_some() {
                return Err(meta_command_error(
                    "agent spawn --slice new requires composed Meta-mode spawn dispatch",
                ));
            }
            if spawn.room.is_some() {
                return Err(meta_command_error(
                    "agent spawn --room requires composed Meta-mode spawn dispatch",
                ));
            }
            let same_model = spawn
                .provider
                .as_deref()
                .is_none_or(|provider| provider == metaagent.provider())
                && spawn
                    .model
                    .as_deref()
                    .is_none_or(|model| Some(model) == metaagent.model());
            Ok(LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
                instructions: spawn.instructions,
                initial_task: spawn.initial_task,
                peer_spawn: None,
                max_context_tokens: spawn.max_context_tokens,
                no_subscribe: false,
                account_profile: spawn.account_profile,
                session_id: session.id().to_string(),
                alias: spawn.alias,
                provider: spawn
                    .provider
                    .or_else(|| Some(metaagent.provider().to_string())),
                model: spawn
                    .model
                    .or_else(|| metaagent.model().map(str::to_string)),
                effort: spawn.effort.or_else(|| {
                    same_model
                        .then(|| metaagent.effort().map(str::to_string))
                        .flatten()
                }),
                service_tier: metaagent.service_tier().map(str::to_string),
                // Omitted, the child takes the parent's effective limit where it is created.
                execution_mode: None,
                permission_level: spawn.permission_level,
                worktree_id: spawn
                    .worktree_id
                    .or_else(|| metaagent.worktree_id().map(str::to_string)),
                kernel_ref: spawn.kernel_ref,
                slice_ref: spawn.slice_ref,
                worktree_placement: spawn.worktree_placement,
                metaagent: false,
            }))
        }
        Some("move") => {
            const MOVE_USAGE: &str = "usage: agent move <agent-ref> (--kernel <machine-ref> | --machine <machine-ref> | --local [--abort-pending])";
            let Some(reference) = args.get(1) else {
                return Err(meta_command_error(MOVE_USAGE));
            };
            let mut machine_ref: Option<String> = None;
            let mut to_local = false;
            let mut abort_pending = false;
            let mut index = 2;
            while index < args.len() {
                match args[index].as_str() {
                    "--kernel" | "--machine" => {
                        let Some(value) = args.get(index + 1) else {
                            return Err(meta_command_error(MOVE_USAGE));
                        };
                        if value.trim().is_empty()
                            || value.trim_start().starts_with('-')
                            || machine_ref.is_some()
                        {
                            return Err(meta_command_error(MOVE_USAGE));
                        }
                        machine_ref = Some(value.clone());
                        index += 2;
                    }
                    "--local" => {
                        to_local = true;
                        index += 1;
                    }
                    "--abort-pending" => {
                        abort_pending = true;
                        index += 1;
                    }
                    _ => return Err(meta_command_error(MOVE_USAGE)),
                }
            }
            if (machine_ref.is_some() && to_local)
                || (machine_ref.is_none() && !to_local)
                || (abort_pending && !to_local)
            {
                return Err(meta_command_error(MOVE_USAGE));
            }
            let agent = room_command_agent(agents, metaagent, reference, room_tools)?;
            if agent.id() == metaagent.id() {
                return Err(meta_command_error(
                    "an agent cannot move itself; ask a parent agent or the owner to move it",
                ));
            }
            if let Some(machine_ref) = machine_ref {
                Ok(LocalDaemonRequest::MoveAgentToRemote(
                    MoveAgentToRemoteRequest {
                        session_id: session.id().to_string(),
                        agent_ref: agent.id().to_string(),
                        machine_ref,
                    },
                ))
            } else {
                Ok(LocalDaemonRequest::MoveAgentToLocal(
                    MoveAgentToLocalRequest {
                        abort_pending,
                        session_id: session.id().to_string(),
                        agent_ref: agent.id().to_string(),
                    },
                ))
            }
        }
        Some("focus") => {
            let Some(reference) = args.get(1) else {
                return Err(meta_command_error("usage: agent focus <owned-agent-ref>"));
            };
            if args.len() > 2 {
                return Err(meta_command_error("usage: agent focus <owned-agent-ref>"));
            }
            let agent = room_command_agent(agents, metaagent, reference, room_tools)?;
            Ok(LocalDaemonRequest::FocusAgent(FocusAgentRequest {
                session_id: session.id().to_string(),
                agent_id: agent.id().to_string(),
            }))
        }
        Some("alias" | "name") => {
            if args.len() < 3 {
                return Err(meta_command_error(
                    "usage: agent alias <owned-agent-ref> <alias|clear>",
                ));
            }
            let agent = room_command_agent(agents, metaagent, &args[1], room_tools)?;
            // Admission judges it: an agent above it, or another of the owner's agents (row 405).
            let alias = args[2..].join(" ");
            let alias = if matches!(alias.as_str(), "clear" | "none" | "-") {
                String::new()
            } else {
                alias
            };
            Ok(LocalDaemonRequest::AliasAgent(AliasAgentRequest {
                session_id: session.id().to_string(),
                agent_id: agent.id().to_string(),
                alias,
            }))
        }
        Some("delete" | "destroy" | "remove") => {
            let Some(reference) = args.get(1) else {
                return Err(meta_command_error("usage: agent delete <owned-agent-ref>"));
            };
            if args.len() > 2 {
                return Err(meta_command_error("usage: agent delete <owned-agent-ref>"));
            }
            let agent = room_command_agent(agents, metaagent, reference, room_tools)?;
            // Admission judges it: an agent above it, or another of the owner's agents (row 405).
            Ok(LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
                session_id: session.id().to_string(),
                agent_id: agent.id().to_string(),
            }))
        }
        Some(verb @ ("hide" | "show" | "unhide")) => {
            let [_, reference] = args else {
                return Err(meta_command_error(format!(
                    "usage: agent {verb} <owned-agent-ref>"
                )));
            };
            let agent = room_command_agent(agents, metaagent, reference, room_tools)?;
            // The owner's own hide, as in the web app: the kernel checks the agent is the caller's owner's.
            Ok(LocalDaemonRequest::HideAgent(crate::local::HideAgentRequest {
                session_id: session.id().to_string(),
                agent_id: agent.id().to_string(),
                hidden: verb == "hide",
            }))
        }
        Some("sub-agents") => {
            if args.len() != 3 {
                return Err(meta_command_error(
                    "usage: agent sub-agents <hide|show> <owned-agent-ref>",
                ));
            }
            let verb = args[1].as_str();
            if !matches!(verb, "hide" | "show" | "unhide") {
                return Err(meta_command_error(
                    "usage: agent sub-agents <hide|show> <owned-agent-ref>",
                ));
            }
            let agent = room_command_agent(agents, metaagent, &args[2], room_tools)?;
            Ok(LocalDaemonRequest::HideSubAgents(
                crate::local::HideSubAgentsRequest {
                    session_id: session.id().to_string(),
                    agent_id: agent.id().to_string(),
                    hidden: verb == "hide",
                },
            ))
        }
        Some("wait") => match args.get(1).map(String::as_str) {
            Some("cancel") if args.len() == 3 => Ok(LocalDaemonRequest::CancelAgentWake(
                crate::local::CancelAgentWakeRequest {
                    session_id: session.id().to_string(),
                    attachment_id: String::new(),
                    wake_id: args[2].clone(),
                },
            )),
            Some("cancel-all") if args.len() == 4 => {
                let started = args[3].parse::<u64>().map_err(|_| {
                    meta_command_error(
                        "usage: agent wait cancel-all <work-id> <started-at-ms>",
                    )
                })?;
                Ok(LocalDaemonRequest::CancelAgentWait(
                    crate::local::CancelAgentWaitRequest {
                        session_id: session.id().to_string(),
                        attachment_id: String::new(),
                        task_id: args[2].clone(),
                        started_at_ms: started,
                    },
                ))
            }
            _ => Err(meta_command_error(
                "usage: agent wait cancel <wake-id> | agent wait cancel-all <work-id> <started-at-ms>",
            )),
        },
        Some("parent") => {
            let usage = || meta_command_error(PARENT_USAGE);
            let [_, reference, parent] = args else {
                return Err(usage());
            };
            let agent = room_command_agent(agents, metaagent, reference, room_tools)?;
            // `none` makes the agent a room agent, as the owner's move to no parent does.
            let parent_agent_id = if parent == "none" {
                None
            } else {
                Some(room_command_agent(agents, metaagent, parent, room_tools)?.id().to_string())
            };
            Ok(LocalDaemonRequest::SetAgentParent(crate::local::SetAgentParentRequest {
                session_id: session.id().to_string(),
                agent_id: agent.id().to_string(),
                parent_agent_id,
            }))
        }
        Some("deadline") => {
            let usage = || meta_command_error(DEADLINE_USAGE);
            match args.get(1..).unwrap_or_default() {
                [verb, reference] if verb == "get" => {
                    let agent = room_command_agent(agents, metaagent, reference, room_tools)?;
                    Ok(LocalDaemonRequest::GetAgentDeadline(crate::local::GetAgentDeadlineRequest {
                        session_id: session.id().to_string(), agent_id: agent.id().to_string(),
                    }))
                }
                [reference, after] => {
                    let deadline_ms = deadline_edit_time(after)?;
                    let agent = room_command_agent(agents, metaagent, reference, room_tools)?;
                    Ok(LocalDaemonRequest::SetAgentDeadline(crate::local::SetAgentDeadlineRequest {
                        session_id: session.id().to_string(), agent_id: agent.id().to_string(), deadline_ms,
                    }))
                }
                _ => Err(usage()),
            }
        }
        Some("resume") => {
            super::resume_args::meta_agent_resume_request(session, metaagent, &args[1..], agents)
        }
        Some("settings") => {
            super::settings_args::meta_agent_settings_request(session, metaagent, &args[1..], agents)
        }
        Some("usage") if args.len() == 1 => Ok(LocalDaemonRequest::GetProviderUsageSnapshot(
            crate::local::GetProviderUsageSnapshotRequest {},
        )),
        Some("profiles") if args.len() == 1 => Ok(LocalDaemonRequest::ListProviderAccountProfiles(
            crate::local::ListProviderAccountProfilesRequest { provider: None },
        )),
        _ => Err(meta_command_error(
            "usage: agent <list|spawn|focus|alias|delete|destroy|hide|show|cancel|deadline|children|revoke|parent|usage|profiles|settings|resume> ...",
        )),
    }
}

/// `environment status|update [from <machine>]|setup|check`: the Project of the room, the room's checkout.
pub(super) fn meta_environment_request(
    session: &crate::session::RuntimeSession,
    args: &[String],
    source_kernel: impl FnOnce(Option<&str>) -> Result<String, DaemonError>,
) -> Result<LocalDaemonRequest, DaemonError> {
    let project_id = session.project_id().to_string();
    let operation_id = format!("agent-{:032x}", rand::random::<u128>());
    let usage =
        || meta_command_error("usage: environment <status|update [from <machine>]|setup|check>");
    match args {
        [word] if word == "status" => Ok(LocalDaemonRequest::GetProjectEnvironment(
            GetProjectEnvironmentRequest {
                project_id,
                checkout_path: Some(session.worktree_id().to_string()),
            },
        )),
        [word] if word == "setup" => Ok(LocalDaemonRequest::RunProjectEnvironmentSetup(
            RunProjectEnvironmentSetupRequest {
                project_id,
                operation_id,
                checkout_path: Some(session.worktree_id().to_string()),
            },
        )),
        [word] if word == "check" => Ok(LocalDaemonRequest::CheckProjectEnvironment(
            CheckProjectEnvironmentRequest {
                project_id,
                operation_id,
                with_agent: false,
            },
        )),
        [word, rest @ ..] if word == "update" => {
            let from = match rest {
                [] => None,
                [from, machine] if from == "from" => Some(machine.as_str()),
                _ => return Err(usage()),
            };
            Ok(LocalDaemonRequest::ImportProjectEnvironmentEntries(
                ImportProjectEnvironmentEntriesRequest {
                    project_id,
                    operation_id,
                    source_kernel_id: source_kernel(from)?,
                    entries: None,
                    checkout_path: Some(session.worktree_id().to_string()),
                },
            ))
        }
        _ => Err(usage()),
    }
}

pub(super) fn meta_slice_request(args: &[String]) -> Result<LocalDaemonRequest, DaemonError> {
    match args.first().map(String::as_str) {
        Some("list" | "ls") => {
            if args.len() != 1 {
                return Err(meta_command_error("usage: slice list"));
            }
            Ok(LocalDaemonRequest::ListSlices(ListSlicesRequest))
        }
        Some("show" | "get") => {
            let Some(slice_ref) = args.get(1) else {
                return Err(meta_command_error("usage: slice show <slice-ref>"));
            };
            if args.len() != 2 {
                return Err(meta_command_error("usage: slice show <slice-ref>"));
            }
            Ok(LocalDaemonRequest::GetSlice(SliceRefRequest {
                slice_ref: slice_ref.clone(),
                interactive: false,
            }))
        }
        Some("start") => meta_slice_ref_request(args, "start", LocalDaemonRequest::StartSlice),
        Some("stop") => meta_slice_ref_request(args, "stop", LocalDaemonRequest::StopSlice),
        Some("status") => {
            let Some(slice_ref) = args.get(1) else {
                return Err(meta_command_error("usage: slice status <slice-ref>"));
            };
            if args.len() != 2 {
                return Err(meta_command_error("usage: slice status <slice-ref>"));
            }
            Ok(LocalDaemonRequest::GetSliceStateStatus(
                SliceStateStatusRequest {
                    slice_ref: slice_ref.clone(),
                },
            ))
        }
        Some("save" | "save-state") => meta_slice_save_request(args),
        Some("backup") => {
            if args.get(1).map(String::as_str) == Some("restore") {
                let (Some(slice_ref), Some(backup_ref)) = (args.get(2), args.get(3)) else {
                    return Err(meta_command_error(
                        "usage: slice backup restore <slice-ref> <backup-ref>",
                    ));
                };
                if args.len() != 4 {
                    return Err(meta_command_error(
                        "usage: slice backup restore <slice-ref> <backup-ref>",
                    ));
                }
                return Ok(LocalDaemonRequest::RestoreSliceBackup(
                    RestoreSliceBackupRequest {
                        slice_ref: slice_ref.clone(),
                        backup_ref: backup_ref.clone(),
                    },
                ));
            }
            let create_offset = usize::from(args.get(1).map(String::as_str) == Some("create"));
            let Some(slice_ref) = args.get(1 + create_offset) else {
                return Err(meta_command_error(
                    "usage: slice backup [create] <slice-ref> [name]",
                ));
            };
            if args.len() > 3 + create_offset {
                return Err(meta_command_error(
                    "usage: slice backup [create] <slice-ref> [name]",
                ));
            }
            Ok(LocalDaemonRequest::CreateSliceBackup(
                CreateSliceBackupRequest {
                    slice_ref: slice_ref.clone(),
                    name: args.get(2 + create_offset).cloned(),
                },
            ))
        }
        _ => Err(meta_command_error(
            "usage: slice <list|show|start|stop|save-state|status|backup> ...",
        )),
    }
}

fn meta_slice_ref_request(
    args: &[String],
    command: &str,
    request: impl FnOnce(SliceRefRequest) -> LocalDaemonRequest,
) -> Result<LocalDaemonRequest, DaemonError> {
    let Some(slice_ref) = args.get(1) else {
        return Err(meta_command_error(format!(
            "usage: slice {command} <slice-ref>"
        )));
    };
    if args.len() != 2 {
        return Err(meta_command_error(format!(
            "usage: slice {command} <slice-ref>"
        )));
    }
    Ok(request(SliceRefRequest {
        slice_ref: slice_ref.clone(),
        interactive: false,
    }))
}

fn meta_slice_save_request(args: &[String]) -> Result<LocalDaemonRequest, DaemonError> {
    let Some(slice_ref) = args.get(1) else {
        return Err(meta_command_error(
            "usage: slice save-state <slice-ref> [--restart-agents|--shutdown] [--this-slice|--future-slices]",
        ));
    };
    let mut mode = None;
    let mut scope = None;
    for flag in &args[2..] {
        match flag.as_str() {
            "--restart-agents" => mode = Some(SliceStateSaveMode::RestartAgents),
            "--shutdown" => mode = Some(SliceStateSaveMode::Shutdown),
            "--this-slice" => scope = Some(SliceStateSaveScope::ThisSlice),
            "--future-slices" => scope = Some(SliceStateSaveScope::FutureSlices),
            _ => {
                return Err(meta_command_error(format!(
                    "unknown slice save-state option `{flag}`"
                )));
            }
        }
    }
    Ok(LocalDaemonRequest::SaveSliceState(SliceStateSaveRequest {
        slice_ref: slice_ref.clone(),
        mode,
        scope,
    }))
}

fn meta_owned_regular_agent_from_session(
    agents: &[crate::agent::AgentInstance],
    metaagent: &crate::agent::AgentInstance,
    reference: &str,
) -> Result<crate::agent::AgentInstance, DaemonError> {
    agents
        .iter()
        .find(|agent| {
            !agent.is_metaagent()
                && agent.parent_agent_id() == Some(metaagent.id())
                && (agent.id() == reference
                    || agent.agent_ref() == reference
                    || agent.alias() == Some(reference))
        })
        .cloned()
        .ok_or_else(|| {
            meta_command_error(format!(
                "agent `{reference}` is not an owned regular agent in this session"
            ))
        })
}

// MP-08 / MP-11: ordinary room admission is transitional; retain legacy
// discovery while disabled, but never use controller links for destruction.
fn room_command_agent(
    agents: &[crate::agent::AgentInstance],
    actor: &crate::agent::AgentInstance,
    reference: &str,
    room_tools: bool,
) -> Result<crate::agent::AgentInstance, DaemonError> {
    if room_tools {
        crate::runtime::room_tool_admission::resolve_agent(agents, actor.session_id(), reference)
            .cloned()
    } else {
        meta_owned_regular_agent_from_session(agents, actor, reference)
    }
}

pub(super) const RESPONSIBLE_USAGE: &str = "usage: workflow responsible <workflow-ref> [you | me | <agent-ref> | <kernel>/<room>/<agent>] [--room <room> [--kernel <kernel>|--machine <machine>]]";

/// Who a `workflow responsible` command names: `None` reads, `you` is the person, `me` the
/// caller, an agent reference one of the caller's Room and `<kernel>/<room>/<agent>` any agent.
pub(super) fn responsible_target(
    session: &crate::session::RuntimeSession,
    actor: &crate::agent::AgentInstance,
    target: &[String],
    agents: &[crate::agent::AgentInstance],
) -> Result<Option<WorkflowResponsibleTarget>, DaemonError> {
    Ok(Some(match target {
        [] => return Ok(None),
        [target] if target == "you" => WorkflowResponsibleTarget::Person,
        [target] if target == "me" => WorkflowResponsibleTarget::Agent {
            kernel_id: session.host_daemon_id().to_string(),
            room_id: session.id().to_string(),
            agent_id: actor.id().to_string(),
        },
        [target] => match target.split('/').collect::<Vec<_>>().as_slice() {
            [kernel_id, room_id, agent_id] => WorkflowResponsibleTarget::Agent {
                kernel_id: (*kernel_id).to_string(),
                room_id: (*room_id).to_string(),
                agent_id: (*agent_id).to_string(),
            },
            [_] => WorkflowResponsibleTarget::Agent {
                kernel_id: session.host_daemon_id().to_string(),
                room_id: session.id().to_string(),
                agent_id: crate::runtime::room_tool_admission::resolve_agent(
                    agents,
                    session.id(),
                    target,
                )?
                .id()
                .to_string(),
            },
            _ => return Err(meta_command_error(RESPONSIBLE_USAGE)),
        },
        _ => return Err(meta_command_error(RESPONSIBLE_USAGE)),
    }))
}

/// `workflow responsible <workflow-ref> [target]` for a workflow of the caller's own Room.
fn meta_workflow_responsible_request(
    session: &crate::session::RuntimeSession,
    actor: &crate::agent::AgentInstance,
    args: &[String],
    agents: &[crate::agent::AgentInstance],
) -> Result<LocalDaemonRequest, DaemonError> {
    let [workflow_ref, target @ ..] = args else {
        return Err(meta_command_error(RESPONSIBLE_USAGE));
    };
    let session_id = session.id().to_string();
    Ok(match responsible_target(session, actor, target, agents)? {
        None => LocalDaemonRequest::ResolveWorkflow(ResolveWorkflowRequest {
            session_id,
            workflow_ref: workflow_ref.clone(),
        }),
        Some(responsible) => {
            LocalDaemonRequest::SetWorkflowResponsible(SetWorkflowResponsibleRequest {
                session_id,
                workflow_ref: workflow_ref.clone(),
                responsible,
            })
        }
    })
}

fn op_nonce() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos())
}

pub(super) fn meta_workflow_request(
    session: &crate::session::RuntimeSession,
    metaagent: &crate::agent::AgentInstance,
    args: &[String],
    agents: &[crate::agent::AgentInstance],
    room_tools: bool,
) -> Result<LocalDaemonRequest, DaemonError> {
    match args.first().map(String::as_str) {
        Some("list" | "ls") | None => {
            let include_archived = match &args[args.len().min(1)..] {
                [] => false,
                [flag] if flag == "--archived" => true,
                _ => return Err(meta_command_error("usage: workflow list [--archived]")),
            };
            Ok(LocalDaemonRequest::ListWorkflows(ListWorkflowsRequest {
                session_id: session.id().to_string(),
                include_archived,
            }))
        }
        Some(action @ ("archive" | "unarchive" | "delete" | "remove")) => {
            let [_, workflow_ref] = args else {
                return Err(meta_command_error(format!(
                    "usage: workflow {action} <workflow-ref>"
                )));
            };
            let workflow_id = workflow_ref.clone();
            let op = match action {
                "archive" | "unarchive" => crate::local::WorkflowDesignOp::WorkflowArchive {
                    workflow_id,
                    archived: action == "archive",
                },
                _ => crate::local::WorkflowDesignOp::WorkflowRemove { workflow_id },
            };
            Ok(LocalDaemonRequest::ApplyWorkflowDesignOp(
                crate::local::ApplyWorkflowDesignOpRequest {
                    session_id: session.id().to_string(),
                    origin_client_id: metaagent.id().to_string(),
                    op_id: format!("room-command-{}", op_nonce()),
                    op,
                },
            ))
        }
        Some("new" | "create") => {
            if args.len() > 2 {
                return Err(meta_command_error("usage: workflow new [alias]"));
            }
            if args.get(1).is_some_and(|arg| arg.starts_with('-')) {
                return Err(meta_command_error("usage: workflow new [alias]"));
            }
            Ok(LocalDaemonRequest::CreateWorkflow(CreateWorkflowRequest {
                session_id: session.id().to_string(),
                alias: args.get(1).cloned(),
            }))
        }
        Some("resolve" | "show" | "get") => {
            let Some(workflow_ref) = args.get(1) else {
                return Err(meta_command_error("usage: workflow resolve <workflow-ref>"));
            };
            if args.len() > 2 {
                return Err(meta_command_error("usage: workflow resolve <workflow-ref>"));
            }
            Ok(LocalDaemonRequest::ResolveWorkflow(
                ResolveWorkflowRequest {
                    session_id: session.id().to_string(),
                    workflow_ref: workflow_ref.clone(),
                },
            ))
        }
        Some("alias" | "name") => {
            if args.len() < 3 {
                return Err(meta_command_error(
                    "usage: workflow alias <workflow-ref> <alias>",
                ));
            }
            Ok(LocalDaemonRequest::AliasWorkflow(AliasWorkflowRequest {
                session_id: session.id().to_string(),
                workflow_ref: args[1].clone(),
                alias: args[2..].join(" "),
                expected_workflow_revision: None,
            }))
        }
        Some("responsible") => meta_workflow_responsible_request(session, metaagent, &args[1..], agents),
        Some("node") => match args.get(1).map(String::as_str) {
            Some("add") => {
                if args.len() != 4 {
                    return Err(meta_command_error(
                        "usage: workflow node add <workflow-ref> <owned-agent-ref>",
                    ));
                }
                let agent = room_command_agent(agents, metaagent, &args[3], room_tools)?;
                Ok(LocalDaemonRequest::AddWorkflowNode(
                    AddWorkflowNodeRequest {
                        session_id: session.id().to_string(),
                        workflow_ref: args[2].clone(),
                        agent_id: agent.id().to_string(),
                        expected_workflow_revision: None,
                    },
                ))
            }
            Some("remove" | "delete") => {
                if args.len() != 4 {
                    return Err(meta_command_error(
                        "usage: workflow node remove <workflow-ref> <node-id>",
                    ));
                }
                Ok(LocalDaemonRequest::RemoveWorkflowNode(
                    RemoveWorkflowNodeRequest {
                        session_id: session.id().to_string(),
                        workflow_ref: args[2].clone(),
                        node_id: args[3].clone(),
                        expected_workflow_revision: None,
                    },
                ))
            }
            Some("instructions" | "instruct") => {
                if args.len() < 4 {
                    return Err(meta_command_error(
                        "usage: workflow node instructions <workflow-ref> <node-id> [instructions]",
                    ));
                }
                let instructions = (!args[4..].is_empty())
                    .then(|| args[4..].join(" "))
                    .filter(|value| !matches!(value.as_str(), "clear" | "none" | "-"));
                Ok(LocalDaemonRequest::UpdateWorkflowNodeInstructions(
                    UpdateWorkflowNodeInstructionsRequest {
                        session_id: session.id().to_string(),
                        workflow_ref: args[2].clone(),
                        node_id: args[3].clone(),
                        instructions,
                        expected_workflow_revision: None,
                    },
                ))
            }
            Some("can-complete" | "complete") => {
                if args.len() != 5 {
                    return Err(meta_command_error(
                        "usage: workflow node can-complete <workflow-ref> <node-id> <true|false>",
                    ));
                }
                Ok(LocalDaemonRequest::SetWorkflowNodeCanCompleteRun(
                    SetWorkflowNodeCanCompleteRunRequest {
                        session_id: session.id().to_string(),
                        workflow_ref: args[2].clone(),
                        node_id: args[3].clone(),
                        can_complete_workflow_run: parse_meta_bool(&args[4])?,
                        expected_workflow_revision: None,
                    },
                ))
            }
            Some("intermediate-output" | "intermediate") => {
                if args.len() != 5 {
                    return Err(meta_command_error(
                        "usage: workflow node intermediate-output <workflow-ref> <node-id> <true|false>",
                    ));
                }
                Ok(
                    LocalDaemonRequest::SetWorkflowNodeCanEmitIntermediateOutput(
                        SetWorkflowNodeCanEmitIntermediateOutputRequest {
                            session_id: session.id().to_string(),
                            workflow_ref: args[2].clone(),
                            node_id: args[3].clone(),
                            can_emit_intermediate_workflow_run_output: parse_meta_bool(&args[4])?,
                            expected_workflow_revision: None,
                        },
                    ),
                )
            }
            Some("wait-for-all-inputs" | "wait-all" | "join") => {
                if args.len() != 5 {
                    return Err(meta_command_error(
                        "usage: workflow node wait-for-all-inputs <workflow-ref> <node-id> <true|false>",
                    ));
                }
                Ok(LocalDaemonRequest::SetWorkflowNodeWaitForAllInputs(
                    SetWorkflowNodeWaitForAllInputsRequest {
                        session_id: session.id().to_string(),
                        workflow_ref: args[2].clone(),
                        node_id: args[3].clone(),
                        wait_for_all_inputs: parse_meta_bool(&args[4])?,
                        expected_workflow_revision: None,
                    },
                ))
            }
            Some("max-turns") => {
                if args.len() != 5 {
                    return Err(meta_command_error(
                        "usage: workflow node max-turns <workflow-ref> <node-id> <number|none>",
                    ));
                }
                let max_turns = match args[4].as_str() {
                    "none" | "clear" | "-" => None,
                    value => Some(value.parse::<u32>().map_err(|error| {
                        meta_command_error(format!("invalid max turns `{value}`: {error}"))
                    })?),
                };
                Ok(LocalDaemonRequest::SetWorkflowNodeMaxTurns(
                    SetWorkflowNodeMaxTurnsRequest {
                        session_id: session.id().to_string(),
                        workflow_ref: args[2].clone(),
                        node_id: args[3].clone(),
                        max_turns,
                        expected_workflow_revision: None,
                    },
                ))
            }
            _ => Err(meta_command_error(
                "usage: workflow node <add|remove|instructions|can-complete|intermediate-output|wait-for-all-inputs|max-turns> ...",
            )),
        },
        Some("endpoint") => match args.get(1).map(String::as_str) {
            Some("new" | "create") => {
                if args.len() < 4 || args.len() > 5 {
                    return Err(meta_command_error(
                        "usage: workflow endpoint new <workflow-ref> <entry-node-id> [alias]",
                    ));
                }
                Ok(LocalDaemonRequest::CreateWorkflowEndpoint(
                    CreateWorkflowEndpointRequest {
                        session_id: session.id().to_string(),
                        workflow_ref: args[2].clone(),
                        entry_node_id: args[3].clone(),
                        alias: args.get(4).cloned(),
                        expected_workflow_revision: None,
                    },
                ))
            }
            Some("alias" | "name") => {
                if args.len() < 5 {
                    return Err(meta_command_error(
                        "usage: workflow endpoint alias <workflow-ref> <endpoint-ref> <alias>",
                    ));
                }
                Ok(LocalDaemonRequest::AliasWorkflowEndpoint(
                    AliasWorkflowEndpointRequest {
                        session_id: session.id().to_string(),
                        workflow_ref: args[2].clone(),
                        endpoint_ref: args[3].clone(),
                        alias: args[4..].join(" "),
                        expected_workflow_revision: None,
                    },
                ))
            }
            _ => Err(meta_command_error(
                "usage: workflow endpoint <new|alias> ...",
            )),
        },
        Some("edge") => match args.get(1).map(String::as_str) {
            Some("add") => {
                if args.len() != 5 {
                    return Err(meta_command_error(
                        "usage: workflow edge add <workflow-ref> <from-node-id> <to-node-id>",
                    ));
                }
                Ok(LocalDaemonRequest::AddWorkflowEdge(
                    AddWorkflowEdgeRequest {
                        session_id: session.id().to_string(),
                        workflow_ref: args[2].clone(),
                        from_node_id: args[3].clone(),
                        to_node_id: args[4].clone(),
                        handoff_schema_ref: None,
                        validation_policy: None,
                        source_side: None,
                        target_side: None,
                        expected_workflow_revision: None,
                    },
                ))
            }
            Some("remove" | "delete") => {
                if args.len() != 4 {
                    return Err(meta_command_error(
                        "usage: workflow edge remove <workflow-ref> <edge-id>",
                    ));
                }
                Ok(LocalDaemonRequest::RemoveWorkflowEdge(
                    RemoveWorkflowEdgeRequest {
                        session_id: session.id().to_string(),
                        workflow_ref: args[2].clone(),
                        edge_id: args[3].clone(),
                        expected_workflow_revision: None,
                    },
                ))
            }
            _ => Err(meta_command_error("usage: workflow edge <add|remove> ...")),
        },
        Some("run") if args.get(1).map(String::as_str) == Some("get") => {
            let Some(workflow_run_ref) = args.get(2) else {
                return Err(meta_command_error("usage: workflow run get <run-ref>"));
            };
            if args.len() > 3 {
                return Err(meta_command_error("usage: workflow run get <run-ref>"));
            }
            Ok(LocalDaemonRequest::GetWorkflowRun(GetWorkflowRunRequest {
                session_id: session.id().to_string(),
                workflow_run_ref: workflow_run_ref.clone(),
            }))
        }
        Some("run" | "start") => {
            const USAGE: &str =
                "usage: workflow run <workflow-ref> <endpoint-ref> [--queue <queue-ref>] [prompt]";
            if args.len() < 3 {
                return Err(meta_command_error(USAGE));
            }
            // `--queue` names the workflow's prompt queue the run waits in; a queue with a higher
            // priority starts first, so an urgent invocation goes ahead of ordinary ones.
            let (queue_ref, prompt) = match args.get(3).map(String::as_str) {
                Some("--queue") => match args.get(4) {
                    Some(queue_ref) => (Some(queue_ref.clone()), &args[5..]),
                    None => return Err(meta_command_error(USAGE)),
                },
                _ => (None, &args[3..]),
            };
            Ok(LocalDaemonRequest::InvokeWorkflowEndpoint(
                InvokeWorkflowEndpointRequest {
                    session_id: session.id().to_string(),
                    workflow_ref: args[1].clone(),
                    endpoint_ref: args[2].clone(),
                    queue_ref,
                    prompt: (!prompt.is_empty()).then(|| prompt.join(" ")),
                    publication_invocation: None,
                },
            ))
        }
        Some("queue") => match args.get(1).map(String::as_str) {
            Some("list") if args.len() == 2 => Ok(LocalDaemonRequest::ListQueuedWorkflowPrompts(
                ListQueuedWorkflowPromptsRequest {
                    session_id: session.id().to_string(),
                },
            )),
            // Raising a waiting invocation moves it to a higher-priority queue; nothing is cancelled
            // and its prompt stays as it was.
            Some("move") if args.len() == 4 => Ok(LocalDaemonRequest::UpdateQueuedWorkflowPrompt(
                UpdateQueuedWorkflowPromptRequest {
                    session_id: session.id().to_string(),
                    queue_item_ref: args[2].clone(),
                    prompt: None,
                    queue_ref: Some(args[3].clone()),
                },
            )),
            _ => Err(meta_command_error(
                "usage: workflow queue list | workflow queue move <queue-item-ref> <queue-ref>",
            )),
        },
        Some("runs") => Ok(LocalDaemonRequest::ListWorkflowRuns(
            ListWorkflowRunsRequest {
                session_id: session.id().to_string(),
                workflow_ref: args.get(1).cloned(),
                cursor: None,
                limit: None,
            },
        )),
        Some("get-run" | "run-status") => {
            let Some(workflow_run_ref) = args.get(1) else {
                return Err(meta_command_error("usage: workflow get-run <run-ref>"));
            };
            if args.len() > 2 {
                return Err(meta_command_error("usage: workflow get-run <run-ref>"));
            }
            Ok(LocalDaemonRequest::GetWorkflowRun(GetWorkflowRunRequest {
                session_id: session.id().to_string(),
                workflow_run_ref: workflow_run_ref.clone(),
            }))
        }
        Some("cancel") => {
            let Some(workflow_run_ref) = args.get(1) else {
                return Err(meta_command_error("usage: workflow cancel <run-ref>"));
            };
            if args.len() > 2 {
                return Err(meta_command_error("usage: workflow cancel <run-ref>"));
            }
            Ok(LocalDaemonRequest::CancelWorkflowRun(
                CancelWorkflowRunRequest {
                    session_id: session.id().to_string(),
                    workflow_run_ref: workflow_run_ref.clone(),
                },
            ))
        }
        Some("resume") => {
            let Some(workflow_run_ref) = args.get(1) else {
                return Err(meta_command_error("usage: workflow resume <run-ref>"));
            };
            if args.len() > 2 {
                return Err(meta_command_error("usage: workflow resume <run-ref>"));
            }
            Ok(LocalDaemonRequest::ResumeWorkflowRun(
                ResumeWorkflowRunRequest {
                    session_id: session.id().to_string(),
                    workflow_run_ref: workflow_run_ref.clone(),
                },
            ))
        }
        _ => Err(meta_command_error(
            "usage: workflow <list|new|resolve|alias|archive|unarchive|delete|node|endpoint|edge|run|runs|get-run|cancel|resume> ...",
        )),
    }
}

pub(super) fn meta_extension_import_request(
    session: &crate::session::RuntimeSession,
    args: &[String],
) -> Result<LocalDaemonRequest, DaemonError> {
    if args.first().map(String::as_str) != Some("import")
        || args.get(1).map(String::as_str) != Some("providers")
    {
        return Err(meta_command_error(
            "usage: extension import providers [--provider <provider>] [--kind all|mcp] [--name <capability>] [--dry-run]",
        ));
    }
    let mut providers = Vec::new();
    let mut kind = None;
    let mut name = None;
    let mut dry_run = false;
    let mut index = 2;
    while index < args.len() {
        match args[index].as_str() {
            "--provider" => {
                let Some(value) = args.get(index + 1) else {
                    return Err(meta_command_error(
                        "usage: extension import providers --provider <provider>",
                    ));
                };
                if value.starts_with("--") {
                    return Err(meta_command_error(
                        "usage: extension import providers --provider <provider>",
                    ));
                }
                providers.push(value.clone());
                index += 2;
            }
            "--kind" => {
                let Some(value) = args.get(index + 1) else {
                    return Err(meta_command_error(
                        "usage: extension import providers --kind all|mcp",
                    ));
                };
                if !matches!(value.as_str(), "all" | "mcp" | "mcps") {
                    return Err(meta_command_error("Skills use an explicit reviewed home catalog import; --kind must be all or mcp"));
                }
                kind = Some(value.clone());
                index += 2;
            }
            "--name" => {
                let Some(value) = args.get(index + 1) else {
                    return Err(meta_command_error(
                        "usage: extension import providers --name <capability>",
                    ));
                };
                if value.starts_with("--") {
                    return Err(meta_command_error(
                        "usage: extension import providers --name <capability>",
                    ));
                }
                name = Some(value.clone());
                index += 2;
            }
            "--dry-run" => {
                dry_run = true;
                index += 1;
            }
            other => {
                return Err(meta_command_error(format!(
                    "unsupported extension import option `{other}`"
                )));
            }
        }
    }
    Ok(LocalDaemonRequest::ImportProviderCapabilities(
        ImportProviderCapabilitiesRequest {
            workspace_id: Some(session.workspace_id().to_string()),
            providers,
            kind,
            name,
            dry_run,
        },
    ))
}

pub(super) fn meta_extension_request(
    session: &crate::session::RuntimeSession,
    metaagent: &crate::agent::AgentInstance,
    kind: ExtensionKind,
    family: &str,
    args: &[String],
    agents: &[crate::agent::AgentInstance],
) -> Result<LocalDaemonRequest, DaemonError> {
    match args.first().map(String::as_str) {
        Some("list" | "ls") => match kind {
            ExtensionKind::Mcp => Ok(LocalDaemonRequest::ListMcpServers(ListMcpServersRequest {
                workspace_id: Some(session.workspace_id().to_string()),
            })),
            _ => Err(meta_command_error(format!(
                "`{family} list` is not supported by Meta-mode run_command"
            ))),
        },
        Some("show" | "get") => {
            let Some(name) = args.get(1) else {
                return Err(meta_command_error(format!("usage: {family} show <name>")));
            };
            if args.len() > 2 {
                return Err(meta_command_error(format!("usage: {family} show <name>")));
            }
            match kind {
                ExtensionKind::Mcp => Ok(LocalDaemonRequest::GetMcpServer(GetMcpServerRequest {
                    workspace_id: Some(session.workspace_id().to_string()),
                    name: name.clone(),
                })),
                _ => Err(meta_command_error(format!(
                    "`{family} show` is not supported by Meta-mode run_command"
                ))),
            }
        }
        Some("install-json" | "update-json") if kind == ExtensionKind::Mcp => {
            let Some(json) = args.get(1) else {
                return Err(meta_command_error(format!(
                    "usage: {family} install-json <mcp-json>"
                )));
            };
            if args.len() > 2 {
                return Err(meta_command_error(format!(
                    "usage: {family} install-json <mcp-json>"
                )));
            }
            let config = serde_json::from_str::<crate::mcp::CharioxMcpServerConfig>(json)
                .map_err(|error| meta_command_error(format!("invalid MCP JSON config: {error}")))?;
            if args.first().map(String::as_str) == Some("install-json") {
                Ok(LocalDaemonRequest::InstallMcpServer(
                    InstallMcpServerRequest {
                        workspace_id: Some(session.workspace_id().to_string()),
                        config,
                    },
                ))
            } else {
                Ok(LocalDaemonRequest::UpdateMcpServer(
                    UpdateMcpServerRequest {
                        workspace_id: Some(session.workspace_id().to_string()),
                        config,
                    },
                ))
            }
        }
        Some("uninstall" | "remove") => {
            let Some(name) = args.get(1) else {
                return Err(meta_command_error(format!(
                    "usage: {family} uninstall <name>"
                )));
            };
            if args.len() > 2 {
                return Err(meta_command_error(format!(
                    "usage: {family} uninstall <name>"
                )));
            }
            match kind {
                ExtensionKind::Mcp => Ok(LocalDaemonRequest::UninstallMcpServer(
                    UninstallMcpServerRequest {
                        workspace_id: Some(session.workspace_id().to_string()),
                        name: name.clone(),
                    },
                )),
                _ => Err(meta_command_error(format!(
                    "`{family} uninstall` is not supported by Meta-mode run_command"
                ))),
            }
        }
        Some("import") => {
            let Some(provider) = args.get(1) else {
                return Err(meta_command_error(format!(
                    "usage: {family} import <provider> [name]"
                )));
            };
            if args.len() > 3 {
                return Err(meta_command_error(format!(
                    "usage: {family} import <provider> [name]"
                )));
            }
            match kind {
                ExtensionKind::Mcp => Ok(LocalDaemonRequest::ImportMcpServers(
                    ImportMcpServersRequest {
                        workspace_id: Some(session.workspace_id().to_string()),
                        provider: provider.clone(),
                        name: args.get(2).cloned(),
                    },
                )),
                _ => Err(meta_command_error(format!(
                    "`{family} import` is not supported by Meta-mode run_command"
                ))),
            }
        }
        Some("grant") => {
            if args.len() != 3 {
                return Err(meta_command_error(format!(
                    "usage: {family} grant <owned-agent-ref> <name>"
                )));
            }
            let agent = meta_owned_regular_agent_from_session(agents, metaagent, &args[1])?;
            Ok(LocalDaemonRequest::GrantAgentExtension(
                GrantAgentExtensionRequest {
                    workspace_id: Some(session.workspace_id().to_string()),
                    agent_ref: agent.agent_ref().to_string(),
                    kind,
                    name: args[2].clone(),
                    environment: None,
                    credential: None,
                    max_safety: None,
                },
            ))
        }
        Some("revoke") => {
            if args.len() != 3 {
                return Err(meta_command_error(format!(
                    "usage: {family} revoke <owned-agent-ref> <name>"
                )));
            }
            let agent = meta_owned_regular_agent_from_session(agents, metaagent, &args[1])?;
            Ok(LocalDaemonRequest::RevokeAgentExtension(
                RevokeAgentExtensionRequest {
                    agent_ref: agent.agent_ref().to_string(),
                    kind,
                    name: args[2].clone(),
                },
            ))
        }
        _ => Err(meta_command_error(format!(
            "usage: {family} <list|show|install|update|uninstall|import|grant|revoke> ..."
        ))),
    }
}

fn parse_meta_bool(value: &str) -> Result<bool, DaemonError> {
    match value {
        "true" | "yes" | "on" | "1" => Ok(true),
        "false" | "no" | "off" | "0" => Ok(false),
        _ => Err(meta_command_error(format!(
            "expected true or false, got `{value}`"
        ))),
    }
}

pub(super) fn meta_credential_request(
    session: &crate::session::RuntimeSession,
    metaagent: &crate::agent::AgentInstance,
    args: &[String],
) -> Result<LocalDaemonRequest, DaemonError> {
    match args.first().map(String::as_str) {
        Some("list" | "ls") | None => {
            Ok(LocalDaemonRequest::ListCredentials(ListCredentialsRequest))
        }
        Some("get" | "show") => {
            let Some(id) = args.get(1) else {
                return Err(meta_command_error("usage: credential get <id>"));
            };
            if args.len() > 2 {
                return Err(meta_command_error("usage: credential get <id>"));
            }
            Ok(LocalDaemonRequest::GetCredential(GetCredentialRequest {
                id: id.clone(),
            }))
        }
        Some("upsert-json") => {
            let Some(json) = args.get(1) else {
                return Err(meta_command_error(
                    "usage: credential upsert-json <credential-json>",
                ));
            };
            if args.len() > 2 {
                return Err(meta_command_error(
                    "usage: credential upsert-json <credential-json>",
                ));
            }
            let credential = serde_json::from_str::<crate::config::UserCredentialConfig>(json)
                .map_err(|error| {
                    meta_command_error(format!("invalid credential JSON config: {error}"))
                })?;
            Ok(LocalDaemonRequest::UpsertCredential(
                UpsertCredentialRequest { credential },
            ))
        }
        Some("remove") => {
            let Some(id) = args.get(1) else {
                return Err(meta_command_error("usage: credential remove <id>"));
            };
            if args.len() > 2 {
                return Err(meta_command_error("usage: credential remove <id>"));
            }
            Ok(LocalDaemonRequest::RemoveCredential(
                RemoveCredentialRequest { id: id.clone() },
            ))
        }
        Some("vault") => match args.get(1).map(String::as_str) {
            Some("status") => Ok(LocalDaemonRequest::GetCredentialVaultStatus(
                GetCredentialVaultStatusRequest,
            )),
            Some("manage") => Ok(LocalDaemonRequest::ManageCredentialVault(
                ManageCredentialVaultRequest {
                    session_id: session.id().to_string(),
                    agent_id: Some(metaagent.id().to_string()),
                },
            )),
            _ => Err(meta_command_error(
                "usage: credential vault <status|manage>",
            )),
        },
        _ => Err(meta_command_error(
            "usage: credential <list|get|upsert-json|remove|vault> ...",
        )),
    }
}

pub(super) fn meta_kernel_command(
    provider_run: Option<&crate::provider::RuntimeProviderRun>,
    metaagent: &crate::agent::AgentInstance,
    request: &LocalDaemonRequest,
) -> KernelCommand {
    let mut command = meta_kernel_command_without_request(metaagent, request);
    command.provider_run_id = provider_run.map(|run| run.id().to_string());
    command
}

pub(super) fn meta_kernel_command_without_request(
    metaagent: &crate::agent::AgentInstance,
    request: &LocalDaemonRequest,
) -> KernelCommand {
    KernelCommand::from_local_request_with_caller(
        format!(
            "metaagent-{}-{}",
            metaagent.id(),
            crate::session::unix_epoch_ms()
        ),
        KernelCommandSource::DaemonBackground,
        KernelCaller {
            caller_id: format!("metaagent:{}", metaagent.id()),
            caller_kind: KernelCallerKind::Metaagent,
            user_id: Some(metaagent.owner_user_id().to_string()),
            client_id: Some(metaagent_command_client_id(metaagent.id())),
            machine_id: None,
            realm_id: None,
            public_key_thumbprint: None,
            metaagent_id: Some(metaagent.id().to_string()),
            // The metaagent reached the kernel through its run's runtime MCP
            // bearer (forwarded by its worker kernel when it runs remotely).
            connection_class: Some(KernelConnectionClass::KernelAgent),
        },
        None,
        Some(metaagent.id().to_string()),
        request,
    )
}

pub(super) fn metaagent_command_client_id(metaagent_id: &str) -> String {
    format!("metaagent:{metaagent_id}:commands")
}
mod app_binding;
pub(super) use app_binding::meta_app_binding_request;

/// MP-08 / MP-10 / MP-11: management uses the same home catalog requests,
/// never the retired extension grant model or prompt invocation heuristics.
pub(super) fn meta_skills_request(
    session: &crate::session::RuntimeSession,
    metaagent: &crate::agent::AgentInstance,
    args: &[String],
) -> Result<LocalDaemonRequest, DaemonError> {
    use crate::skill::v2::{SkillCatalogMutation, SkillsV2Request};
    let request = match args.first().map(String::as_str) {
        None | Some("list" | "ls") if args.len() <= 1 => SkillsV2Request::List {
            session_id: session.id().to_string(), agent_id: metaagent.id().to_string(),
            cursor: None, limit: 50,
        },
        Some("show" | "get" | "load") if args.len() == 2 => SkillsV2Request::Load {
            session_id: session.id().to_string(), agent_id: metaagent.id().to_string(), skill_id: args[1].clone(),
        },
        Some("preview") if args.len() == 2 => SkillsV2Request::Preview {
            mutation: serde_json::from_str::<SkillCatalogMutation>(&args[1])
                .map_err(|_|meta_command_error("invalid Skills v2 mutation; use scope, expected_revision and reviewed actions"))?,
        },
        Some("mutate") if args.len() == 3 => SkillsV2Request::Mutate {
            review_receipt_id: args[1].clone(),
            mutation: serde_json::from_str::<SkillCatalogMutation>(&args[2])
                .map_err(|_|meta_command_error("invalid Skills v2 mutation; preview the exact action batch first"))?,
        },
        _ => return Err(meta_command_error("usage: skills [list|show <id>|preview <mutation-json>|mutate <review-id> <mutation-json>]; skills have no grant/revoke operation")),
    };
    Ok(LocalDaemonRequest::SkillsV2(request))
}
