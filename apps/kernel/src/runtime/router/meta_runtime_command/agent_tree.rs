//! Room commands for the agent tree: a parent reads and controls the agents below it.
use super::agent_peer::PeerTarget;
use super::request::meta_kernel_command;
use super::result::{meta_command_error, meta_command_failure_result};
use super::*;

/// What a spawner is told about the peer it created in another room.
pub(super) const PEER_LIFETIME: &str = "the new agent belongs to that room and its owner and stays until the owner deletes it or you end (it is deleted with you or your room); you cannot delete it, and `agent cancel <agent> --room <room>` stops its turn";

/// The standing approval of an agent's watched commands, as `agent children` lists it and `agent revoke` names it.
const WATCHED_PROCESS_GRANT: &str = "watched-process";
const REVOKE_USAGE: &str = "usage: agent revoke <agent-ref> watched-process";

/// `agent children` lists at most this many descendants.
const CHILDREN_LISTED_LIMIT: usize = 64;

impl CommandRouter {
    /// The commands that read or control the tree below the caller; `None` for any other command.
    pub(super) async fn dispatch_meta_agent_tree_command(
        &self,
        provider_run: Option<&crate::provider::RuntimeProviderRun>,
        session: &crate::session::RuntimeSession,
        caller: &crate::agent::AgentInstance,
        command: &str,
        tokens: &[String],
    ) -> Result<Option<RuntimeToolResult>, DaemonError> {
        if let Some(result) = self
            .account_copy_targets_command(session, caller, command, tokens)
            .await
        {
            return Ok(Some(result));
        }
        if let Some(identity) = self
            .kernel_identity_command(provider_run, session, caller, command, tokens)
            .await
        {
            return Ok(Some(identity));
        }
        if let Some(listed) = self.reach_list_result(session, caller, command, tokens) {
            return Ok(Some(listed));
        }
        if let Some(placed) = self
            .dispatch_workflow_responsible_placed(session, caller, command, tokens)
            .await
        {
            return Ok(Some(placed));
        }
        if let Some(placed) = self
            .dispatch_workflow_run_placed(provider_run, session, caller, command, tokens)
            .await
        {
            return Ok(Some(placed));
        }
        if tokens.first().map(String::as_str) != Some("agent") {
            return Ok(None);
        }
        let args = tokens.get(2..).unwrap_or_default();
        Ok(match tokens.get(1).map(String::as_str) {
            Some("status") => {
                Some(self.dispatch_meta_agent_status_command(session, caller, command, args))
            }
            Some("usage") if !args.is_empty() => {
                let result = async {
                    let (target_session_id, target_agent_id) = match args {
                        [who] if who == "self" => {
                            (session.id().to_string(), caller.id().to_string())
                        }
                        [who] => {
                            let target = self
                                .runtime_state
                                .resolve_message_target(session, caller, None, who)?;
                            (target.session_id().to_string(), target.id().to_string())
                        }
                        [who, flag, room] if flag == "--room" => {
                            let room_id = self
                                .runtime_state
                                .resolve_session_ref_id(room, None)
                                .await?;
                            let target = self.runtime_state.resolve_message_target(
                                session,
                                caller,
                                Some(&room_id),
                                who,
                            )?;
                            (target.session_id().to_string(), target.id().to_string())
                        }
                        _ => {
                            return Err(meta_command_error(
                                "usage: agent usage [self | <agent-ref> [--room <room>]]",
                            ))
                        }
                    };
                    let request = LocalDaemonRequest::GetAgentUsageSnapshot(
                        crate::local::GetAgentUsageSnapshotRequest {
                            session_id: target_session_id,
                            agent_id: target_agent_id,
                        },
                    );
                    Box::pin(
                        self.dispatch(meta_kernel_command(provider_run, caller, &request), request),
                    )
                    .await
                }
                .await;
                Some(match result {
                    Ok(response) => super::result::meta_command_success_result(
                        command,
                        &response,
                        session,
                        caller,
                        self.runtime_state.room_agent_tools_enabled(),
                    ),
                    Err(error) => meta_command_failure_result(command, error),
                })
            }
            Some("settings") if args.first().is_none_or(|arg| arg != "set") => {
                let result = match args {
                    [] | [_] => super::settings_args::settings_target(
                        caller,
                        &self.runtime_state.list_agents(),
                        args.first().map(String::as_str),
                    )
                    .and_then(|agent| {
                        Ok(serde_json::json!({
                            "type": "AgentSettings",
                            "agent": super::summary::summarize_meta_agent(agent),
                            "settings": super::result::agent_settings_details(agent),
                            "instructions": self.runtime_state.agent_instructions(agent.id())?,
                            "pending": agent.pending_profile(),
                        }))
                    }),
                    _ => Err(meta_command_error("usage: agent settings [<agent>]")),
                };
                Some(match result {
                    Ok(response) => RuntimeToolResult {
                        ok: true,
                        payload: serde_json::json!({ "command": command, "response": response }),
                    },
                    Err(error) => meta_command_failure_result(command, error),
                })
            }
            Some("deadline") if args.iter().any(|arg| arg == "--room") => {
                let result = async {
                    // A read names no time; a set names the new one or `none`.
                    let (reference, value, room) = match args {
                        [verb, reference, flag, room] if verb == "get" && flag == "--room" => {
                            (reference, None, room)
                        }
                        [reference, value, flag, room] if flag == "--room" => {
                            (reference, Some(value), room)
                        }
                        _ => return Err(meta_command_error(super::request::DEADLINE_USAGE)),
                    };
                    let room = self
                        .runtime_state
                        .resolve_session_ref_id(room, None)
                        .await?;
                    let target = self.runtime_state.resolve_message_target(
                        session,
                        caller,
                        Some(&room),
                        reference,
                    )?;
                    let request = match value {
                        None => LocalDaemonRequest::GetAgentDeadline(
                            crate::local::GetAgentDeadlineRequest {
                                session_id: target.session_id().into(),
                                agent_id: target.id().into(),
                            },
                        ),
                        Some(value) => LocalDaemonRequest::SetAgentDeadline(
                            crate::local::SetAgentDeadlineRequest {
                                session_id: target.session_id().into(),
                                agent_id: target.id().into(),
                                deadline_ms: super::request::deadline_edit_time(value)?,
                            },
                        ),
                    };
                    Box::pin(
                        self.dispatch(meta_kernel_command(provider_run, caller, &request), request),
                    )
                    .await
                }
                .await;
                Some(match result {
                    Ok(response) => super::result::meta_command_success_result(
                        command,
                        &response,
                        session,
                        caller,
                        self.runtime_state.room_agent_tools_enabled(),
                    ),
                    Err(error) => meta_command_failure_result(command, error),
                })
            }
            // PA10: take back or re-arm the usage-limit resume of an agent in another room of the
            // owner, routed like `agent deadline --room` and admitted like `agent cancel --room`.
            Some("resume") if args.iter().any(|arg| arg == "--room") => {
                let result = async {
                    let (action, reference, room) = match args {
                        [verb, reference, flag, room] if verb == "cancel" && flag == "--room" => {
                            (crate::local::UsageLimitStopAction::Cancel, reference, room)
                        }
                        [reference, flag, room] if flag == "--room" => (
                            crate::local::UsageLimitStopAction::ResumeWhenBack,
                            reference,
                            room,
                        ),
                        _ => return Err(meta_command_error(super::resume_args::USAGE)),
                    };
                    let room = self
                        .runtime_state
                        .resolve_session_ref_id(room, None)
                        .await?;
                    let target = self.runtime_state.resolve_message_target(
                        session,
                        caller,
                        Some(&room),
                        reference,
                    )?;
                    let request = super::resume_args::usage_limit_request(
                        target.session_id(),
                        target.id(),
                        action,
                    );
                    Box::pin(
                        self.dispatch(meta_kernel_command(provider_run, caller, &request), request),
                    )
                    .await
                }
                .await;
                Some(match result {
                    Ok(response) => super::result::meta_command_success_result(
                        command,
                        &response,
                        session,
                        caller,
                        self.runtime_state.room_agent_tools_enabled(),
                    ),
                    Err(error) => meta_command_failure_result(command, error),
                })
            }
            Some("cancel") => Some(
                self.dispatch_meta_agent_cancel_command(
                    provider_run,
                    session,
                    caller,
                    command,
                    args,
                )
                .await?,
            ),
            Some("withdraw-reply") => {
                Some(self.dispatch_withdraw_reply_command(session, caller, command, args))
            }
            Some("promote") => Some(
                self.dispatch_meta_agent_promote_command(
                    provider_run,
                    session,
                    caller,
                    command,
                    args,
                )
                .await,
            ),
            Some(verb @ ("steer" | "message")) => Some(
                self.dispatch_meta_agent_message_command(
                    provider_run,
                    session,
                    caller,
                    command,
                    verb == "steer",
                    args,
                )
                .await,
            ),
            Some("delete" | "destroy" | "remove")
                if args
                    .iter()
                    .any(|arg| matches!(arg.as_str(), "--finished" | "--dry-run")) =>
            {
                Some(
                    self.dispatch_meta_agent_delete_finished_command(
                        provider_run,
                        session,
                        caller,
                        command,
                        args,
                    )
                    .await,
                )
            }
            Some("delete" | "destroy" | "remove")
                if args
                    .iter()
                    .any(|arg| matches!(arg.as_str(), "--room" | "--kernel" | "--machine")) =>
            {
                let usage = "usage: agent delete <agent> [--room <room> [--kernel <kernel>|--machine <machine>]]";
                let Some((reference, options)) = args.split_first() else {
                    return Ok(Some(meta_command_failure_result(
                        command,
                        meta_command_error(usage),
                    )));
                };
                let Some(PeerTarget {
                    room: Some(room),
                    kernel,
                    ..
                }) = PeerTarget::parse(options, false)
                else {
                    return Ok(Some(meta_command_failure_result(
                        command,
                        meta_command_error(usage),
                    )));
                };
                if let Some(kernel) = kernel {
                    let is_local = {
                        let config = self.config_projection.snapshot();
                        let trimmed = kernel.trim();
                        trimmed == config.daemon_id
                            || config
                                .machine_name()
                                .as_deref()
                                .is_some_and(|name| name == trimmed)
                    };
                    if !is_local {
                        return Ok(Some(
                            match self
                                .delete_agent_on_kernel(
                                    provider_run,
                                    session,
                                    caller,
                                    kernel,
                                    room,
                                    reference,
                                )
                                .await
                            {
                                Ok(response) => RuntimeToolResult {
                                    ok: true,
                                    payload: serde_json::json!({
                                        "command": command,
                                        "response": response,
                                    }),
                                },
                                Err(error) => meta_command_failure_result(command, error),
                            },
                        ));
                    }
                }
                let result = async {
                    let room = self
                        .runtime_state
                        .resolve_session_ref_id(room, None)
                        .await?;
                    let target = self.runtime_state.resolve_message_target(
                        session,
                        caller,
                        Some(&room),
                        reference,
                    )?;
                    let request = LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
                        session_id: room,
                        agent_id: target.id().into(),
                    });
                    Box::pin(
                        self.dispatch(meta_kernel_command(provider_run, caller, &request), request),
                    )
                    .await
                }
                .await;
                Some(match result {
                    Ok(response) => super::result::meta_command_success_result(
                        command,
                        &response,
                        session,
                        caller,
                        self.runtime_state.room_agent_tools_enabled(),
                    ),
                    Err(error) => meta_command_failure_result(command, error),
                })
            }
            // Any other agent of the owner's Room: the owner's own delete, with the subtree listed.
            Some("delete" | "destroy" | "remove")
                if args.len() == 1
                    && self.runtime_state.room_agent_tools_enabled()
                    && self
                        .runtime_state
                        .session_agents(session.id())
                        .iter()
                        .any(|agent| {
                            (agent.id() == args[0]
                                || agent.agent_ref() == args[0]
                                || agent.alias() == Some(args[0].as_str()))
                                && agent.parent_agent_id() != Some(caller.id())
                        }) =>
            {
                Some(
                    self.dispatch_meta_agent_delete_command(
                        provider_run,
                        session,
                        caller,
                        command,
                        &args[0],
                    )
                    .await,
                )
            }
            Some("delete" | "destroy" | "remove")
                if args.len() == 1 && self.runtime_state.room_agent_tools_enabled() =>
            {
                let agents = self.runtime_state.session_agents(session.id());
                if agents.iter().any(|agent| {
                    agent.id() == args[0]
                        || agent.agent_ref() == args[0]
                        || agent.alias() == Some(args[0].as_str())
                }) {
                    None
                } else {
                    self.runtime_state
                        .durable_state_store()
                        .deleted_spawned_child(caller, &args[0])?
                        .map(|deleted| RuntimeToolResult {
                            ok: true,
                            payload: serde_json::json!({
                                "command":command,
                                "response": {
                                    "type":"AgentDestroyed",
                                    "agent":super::summary::summarize_meta_agent(&deleted.agent),
                                    "already_deleted":true,
                                    "deleted_at_ms":deleted.deleted_at_ms,
                                    "reason":"The kernel already deleted this sub-agent.",
                                },
                            }),
                        })
                }
            }
            Some("children") => {
                Some(self.meta_agent_children_result(session, caller, command, args))
            }
            Some("revoke") => Some(self.meta_agent_revoke_result(session, caller, command, args)),
            Some("answer" | "pass" | "withdraw") => Some(
                self.dispatch_meta_child_decision_command(session, caller, command, tokens)
                    .await?,
            ),
            _ => None,
        })
    }

    /// Sets the child's own deadline to `after` from now. The parent's limit does not bound it.
    /// A child that cannot be bounded is not left running.
    pub(super) async fn arm_child_deadline(
        &self,
        provider_run: Option<&crate::provider::RuntimeProviderRun>,
        parent: &crate::agent::AgentInstance,
        child: &crate::agent::AgentInstance,
        after: std::time::Duration,
    ) -> Result<(), DaemonError> {
        let deadline_ms = crate::session::unix_epoch_ms()
            .saturating_add(u64::try_from(after.as_millis()).unwrap_or(u64::MAX));
        // A retried spawn finds its child already bounded; keep the earlier limit on a spawn retry.
        if let LocalDaemonResponse::AgentDeadline {
            deadline: Some(current),
        } = self
            .runtime_state
            .get_agent_deadline(crate::local::GetAgentDeadlineRequest {
                session_id: child.session_id().to_string(),
                agent_id: child.id().to_string(),
            })?
        {
            if current.deadline_ms <= deadline_ms {
                return Ok(());
            }
        }
        let request = LocalDaemonRequest::SetAgentDeadline(crate::local::SetAgentDeadlineRequest {
            session_id: child.session_id().to_string(),
            agent_id: child.id().to_string(),
            deadline_ms: Some(deadline_ms),
        });
        if let Err(error) =
            Box::pin(self.dispatch(meta_kernel_command(provider_run, parent, &request), request))
                .await
        {
            let destroy = LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
                session_id: child.session_id().to_string(),
                agent_id: child.id().to_string(),
            });
            let _ = Box::pin(
                self.dispatch(meta_kernel_command(provider_run, parent, &destroy), destroy),
            )
            .await;
            return Err(error);
        }
        Ok(())
    }

    /// `agent delete <agent> --finished [--dry-run] [--room <room>]`: deletes only finished
    /// agents of the target subtree under an atomic cross-Room admission fence, keeping active
    /// agents and their ancestor chain with reasons.
    async fn dispatch_meta_agent_delete_finished_command(
        &self,
        provider_run: Option<&crate::provider::RuntimeProviderRun>,
        session: &crate::session::RuntimeSession,
        caller: &crate::agent::AgentInstance,
        command: &str,
        args: &[String],
    ) -> RuntimeToolResult {
        let result = async {
            let mut reference: Option<String> = None;
            let mut room_arg: Option<String> = None;
            let mut finished = false;
            let mut dry_run = false;
            let mut index = 0;
            while index < args.len() {
                match args[index].as_str() {
                    "--finished" => {
                        finished = true;
                        index += 1;
                    }
                    "--dry-run" => {
                        dry_run = true;
                        index += 1;
                    }
                    "--room" => {
                        let Some(value) = args.get(index + 1).filter(|v| !v.starts_with("--"))
                        else {
                            return Err(meta_command_error(
                                "usage: agent delete <agent> --finished [--dry-run] [--room <room>]",
                            ));
                        };
                        room_arg = Some(value.clone());
                        index += 2;
                    }
                    other if other.starts_with("--") => {
                        return Err(meta_command_error(
                            "usage: agent delete <agent> --finished [--dry-run] [--room <room>]",
                        ));
                    }
                    other => {
                        if reference.replace(other.to_string()).is_some() {
                            return Err(meta_command_error(
                                "usage: agent delete <agent> --finished [--dry-run] [--room <room>]",
                            ));
                        }
                        index += 1;
                    }
                }
            }
            let Some(reference) = reference else {
                return Err(meta_command_error(
                    "usage: agent delete <agent> --finished [--dry-run] [--room <room>]",
                ));
            };
            if !finished {
                return Err(meta_command_error(
                    "usage: agent delete <agent> --finished [--dry-run] [--room <room>]",
                ));
            }
            let (target_room, target) = if let Some(room_ref) = room_arg.as_deref() {
                let room_id = self
                    .runtime_state
                    .resolve_session_ref_id(room_ref, None)
                    .await?;
                let target = self.runtime_state.resolve_message_target(
                    session,
                    caller,
                    Some(&room_id),
                    &reference,
                )?;
                (room_id, target)
            } else {
                let agents = self.runtime_state.session_agents(session.id());
                let target = crate::runtime::room_tool_admission::resolve_agent(
                    &agents,
                    session.id(),
                    &reference,
                )?
                .clone();
                if target.parent_agent_id() != Some(caller.id()) {
                    self.runtime_state.authorize_delete_scope(caller, &target)?;
                }
                (session.id().to_string(), target)
            };
            let request = LocalDaemonRequest::DeleteFinishedAgents(
                crate::local::DeleteFinishedAgentsRequest {
                    session_id: target_room,
                    agent_id: target.id().into(),
                    dry_run,
                },
            );
            Box::pin(self.dispatch(meta_kernel_command(provider_run, caller, &request), request))
                .await
        }
        .await;
        match result {
            Ok(response) => super::result::meta_command_success_result(
                command,
                &response,
                session,
                caller,
                self.runtime_state.room_agent_tools_enabled(),
            ),
            Err(error) => meta_command_failure_result(command, error),
        }
    }

    /// `agent delete <agent>` for an agent that is not the caller's own child: the owner's delete.
    /// The agent goes with everything below it, running or not, and the result lists all of them.
    async fn dispatch_meta_agent_delete_command(
        &self,
        provider_run: Option<&crate::provider::RuntimeProviderRun>,
        session: &crate::session::RuntimeSession,
        caller: &crate::agent::AgentInstance,
        command: &str,
        reference: &str,
    ) -> RuntimeToolResult {
        let result = async {
            let agents = self.runtime_state.session_agents(session.id());
            let target = crate::runtime::room_tool_admission::resolve_agent(
                &agents,
                session.id(),
                reference,
            )?;
            self.runtime_state.authorize_delete_scope(caller, target)?;
            // Read before the delete: afterwards the subtree is gone.
            let everyone = self.runtime_state.list_agents();
            let subtree = std::iter::once(target.clone())
                .chain(
                    crate::agent::authority_limit::descendants(target.id(), &everyone)
                        .into_iter()
                        .cloned(),
                )
                .collect::<Vec<_>>();
            let request = LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
                session_id: session.id().into(),
                agent_id: target.id().into(),
            });
            let response = Box::pin(
                self.dispatch(meta_kernel_command(provider_run, caller, &request), request),
            )
            .await?;
            let goes = subtree
                .iter()
                .map(|agent| {
                    let mut summary = super::summary::summarize_meta_agent(agent);
                    summary["running"] = serde_json::json!(
                        agent.state() == crate::agent::AgentState::Working
                            || session.active_prompt_for_agent(agent.id()).is_some()
                    );
                    summary
                })
                .collect::<Vec<_>>();
            Ok::<_, DaemonError>((response, goes))
        }
        .await;
        match result {
            Ok((response, deleted)) => {
                let mut result = super::result::meta_command_success_result(
                    command,
                    &response,
                    session,
                    caller,
                    self.runtime_state.room_agent_tools_enabled(),
                );
                result.payload["response"]["deleted"] = serde_json::json!(deleted);
                result
            }
            Err(error) => meta_command_failure_result(command, error),
        }
    }

    /// `agent cancel <agent>` stops the active turn of an agent below the caller and keeps the agent.
    pub(super) async fn dispatch_meta_agent_cancel_command(
        &self,
        provider_run: Option<&crate::provider::RuntimeProviderRun>,
        session: &crate::session::RuntimeSession,
        parent: &crate::agent::AgentInstance,
        command: &str,
        args: &[String],
    ) -> Result<RuntimeToolResult, DaemonError> {
        let usage = || {
            Ok(meta_command_failure_result(
                command,
                meta_command_error(
                    "usage: agent cancel <agent-ref> [--room <room> [--kernel <kernel>|--machine <machine>]]",
                ),
            ))
        };
        let Some((reference, options)) = args.split_first() else {
            return usage();
        };
        let Some(PeerTarget { room, kernel, .. }) = PeerTarget::parse(options, false) else {
            return usage();
        };
        if let (Some(kernel), Some(room)) = (kernel, room) {
            match self.runtime_state.resolve_peer_kernel(kernel).await {
                Ok(Some(kernel)) => {
                    return Ok(
                        match self
                            .cancel_peer_agent_on_kernel(parent, &kernel, room, reference)
                            .await
                        {
                            Ok(cancelled) => RuntimeToolResult {
                                ok: true,
                                payload: serde_json::json!({"command": command, "response": cancelled}),
                            },
                            Err(error) => meta_command_failure_result(command, error),
                        },
                    );
                }
                Ok(None) => {}
                Err(error) => return Ok(meta_command_failure_result(command, error)),
            }
        }
        let target = match room {
            Some(room) => match self.runtime_state.resolve_session_ref_id(room, None).await {
                Ok(room) => self.runtime_state.resolve_message_target(
                    session,
                    parent,
                    Some(&room),
                    reference,
                ),
                Err(error) => Err(error),
            },
            None => {
                self.resolve_owned_regular_agent(session.id(), parent, reference)
                    .await
            }
        };
        let target = match target {
            Ok(target) => target,
            Err(error) => return Ok(meta_command_failure_result(command, error)),
        };
        // In another room the kernel cancels through that agent's own delivery seat, so the
        // caller never joins the room; the command still records the caller.
        let attachment_id = if target.session_id() == session.id() {
            self.ensure_metaagent_command_attachment(session.id(), parent)
                .await
        } else {
            self.runtime_state
                .ensure_agent_message_attachment(target.session_id(), &target)
        };
        let attachment_id = match attachment_id {
            Ok(id) => id,
            Err(error) => return Ok(meta_command_failure_result(command, error)),
        };
        let request =
            LocalDaemonRequest::CancelActivePrompt(crate::local::CancelActivePromptRequest {
                session_id: target.session_id().to_string(),
                attachment_id,
                target_agent_id: Some(target.id().to_string()),
                expected_prompt_id: None,
                expected_stop_ends: None,
            });
        match Box::pin(self.dispatch(meta_kernel_command(provider_run, parent, &request), request))
            .await
        {
            // An uncorrelated Stop of an idle agent succeeds with NothingToStop.
            Ok(LocalDaemonResponse::NothingToStop { .. }) => Ok(RuntimeToolResult {
                ok: true,
                payload: serde_json::json!({"command":command,"response":{
                    "agent_id":target.id(),"already_idle":true,"cancelled":false,
                    "message":"The agent is already idle; there is no active turn to cancel."
                }}),
            }),
            Ok(response) => Ok(super::result::meta_command_success_result(
                command,
                &response,
                session,
                parent,
                self.runtime_state.room_agent_tools_enabled(),
            )),
            Err(error) => Ok(meta_command_failure_result(command, error)),
        }
    }

    /// `agent delete <agent> --room <room> --kernel <kernel>` on another kernel of the owner.
    async fn delete_agent_on_kernel(
        &self,
        provider_run: Option<&crate::provider::RuntimeProviderRun>,
        session: &crate::session::RuntimeSession,
        caller: &crate::agent::AgentInstance,
        kernel: &str,
        room: &str,
        reference: &str,
    ) -> Result<serde_json::Value, DaemonError> {
        if self.runtime_state.drives_as_room_guest(session, caller) {
            return Err(crate::runtime::room_tool_admission::denied(
                "only the kernel owner's agents can delete agents on another kernel",
            ));
        }
        let Some(provider_run) = provider_run else {
            return Err(meta_command_error(
                "deleting an agent on another kernel requires a live provider run",
            ));
        };
        let reach = self.runtime_state.reach_caller_for_run(provider_run.id())?;
        let resolved = self
            .forward_room_agent_request(
                &reach,
                kernel,
                LocalDaemonRequest::ResolveSession(crate::local::ResolveSessionRequest {
                    session_ref: room.into(),
                    workspace_id: None,
                }),
            )
            .await?;
        let session_id = resolved
            .pointer("/SessionResolved/session/id")
            .or_else(|| resolved.pointer("/SessionResolved/session_id"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| {
                meta_command_error(format!(
                    "room `{room}` could not be resolved on kernel `{kernel}`"
                ))
            })?;
        let listed = self
            .forward_room_agent_request(
                &reach,
                kernel,
                LocalDaemonRequest::ListAgents(crate::local::ListAgentsRequest {
                    session_id: session_id.clone(),
                }),
            )
            .await?;
        let wanted = reference.trim_start_matches('@');
        let matches = listed
            .pointer("/AgentsListed/agents")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter(|agent| {
                agent.get("id").and_then(serde_json::Value::as_str) == Some(wanted)
                    || agent.get("agent_ref").and_then(serde_json::Value::as_str) == Some(wanted)
                    || agent.get("alias").and_then(serde_json::Value::as_str) == Some(wanted)
            })
            .filter_map(|agent| {
                agent
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .collect::<Vec<_>>();
        let agent_id = match matches.as_slice() {
            [id] => id.clone(),
            [] => {
                return Err(meta_command_error(format!(
                    "agent `{reference}` was not found in room `{room}` on kernel `{kernel}`"
                )));
            }
            _ => {
                return Err(meta_command_error(format!(
                    "multiple agents match `{reference}` in room `{room}` on kernel `{kernel}`"
                )));
            }
        };
        let destroyed = self
            .forward_room_agent_request(
                &reach,
                kernel,
                LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
                    session_id: session_id.clone(),
                    agent_id: agent_id.clone(),
                }),
            )
            .await?;
        Ok(serde_json::json!({
            "type": "AgentDestroyed",
            "kernel": kernel,
            "room": session_id,
            "agent": destroyed.pointer("/AgentDestroyed/agent").cloned().unwrap_or_else(|| serde_json::json!({"id": agent_id})),
        }))
    }

    async fn forward_room_agent_request(
        &self,
        reach: &crate::runtime::state::reach::ReachCaller,
        kernel: &str,
        request: LocalDaemonRequest,
    ) -> Result<serde_json::Value, DaemonError> {
        self.runtime_state
            .authorize_gateway_request(&reach.id, &request)?;
        let origin = reach.origin();
        let command_id = format!("{}:{}", reach.id, rand::random::<u64>());
        crate::runtime::kernel_gateway::forward_audited(
            self,
            &origin,
            &origin,
            &command_id,
            kernel,
            &request,
        )
        .await
        .map_err(|failure| DaemonError::LocalTransport {
            operation: "agent.delete",
            message: failure.message(),
        })
    }

    /// `agent cancel <agent> --room <room> --kernel <kernel>` on another kernel of the owner.
    async fn cancel_peer_agent_on_kernel(
        &self,
        parent: &crate::agent::AgentInstance,
        kernel: &str,
        room: &str,
        reference: &str,
    ) -> Result<serde_json::Value, DaemonError> {
        let request_id = self
            .runtime_state
            .peer_cancel_request_id(parent, kernel, room, reference)?;
        let (target, duplicate, _) = self
            .runtime_state
            .relay_peer_agent(
                parent,
                kernel,
                room,
                reference,
                crate::runtime::state::peer_agent_outbound::PeerAgentCall::Cancel,
                request_id,
            )
            .await?;
        Ok(
            serde_json::json!({"cancelled": true, "duplicate": duplicate, "kernel": target.kernel_id, "room": target.room_id, "agent": target.agent_id}),
        )
    }

    /// `agent status <agent-ref> [--before <job-id>]`: routes directly to `chariox.get_session_agent`.
    fn dispatch_meta_agent_status_command(
        &self,
        session: &crate::session::RuntimeSession,
        caller: &crate::agent::AgentInstance,
        command: &str,
        args: &[String],
    ) -> RuntimeToolResult {
        let arguments = match args {
            [agent] => serde_json::json!({ "agent": agent }),
            [agent, flag, before] if flag == "--before" => {
                serde_json::json!({ "agent": agent, "before": before })
            }
            _ => {
                return meta_command_failure_result(
                    command,
                    meta_command_error("usage: agent status <agent-ref> [--before <job-id>]"),
                );
            }
        };
        match self
            .runtime_state
            .get_session_agent_for_room_command(session.id(), caller, arguments)
        {
            Ok(status) if status.ok => RuntimeToolResult {
                ok: true,
                payload: serde_json::json!({
                    "command": command,
                    "response": status.payload,
                }),
            },
            Ok(mut refused) => {
                refused.payload["command"] =
                    super::result::redacted_meta_command_for_payload(command).into();
                refused
            }
            Err(error) => meta_command_failure_result(command, error),
        }
    }

    /// `agent revoke <agent> watched-process` withdraws the standing approval a person gave an agent
    /// below the caller with "Allow for this agent": its next watched command asks again.
    fn meta_agent_revoke_result(
        &self,
        session: &crate::session::RuntimeSession,
        caller: &crate::agent::AgentInstance,
        command: &str,
        args: &[String],
    ) -> RuntimeToolResult {
        let result = (|| {
            let [reference, grant] = args else {
                return Err(meta_command_error(REVOKE_USAGE));
            };
            if grant != WATCHED_PROCESS_GRANT {
                return Err(meta_command_error(REVOKE_USAGE));
            }
            let agents = self.runtime_state.session_agents(session.id());
            let agent = crate::runtime::room_tool_admission::resolve_agent(
                &agents,
                caller.session_id(),
                reference,
            )?;
            self.runtime_state.authorize_agent_control(caller, agent)?;
            let was_held = self.runtime_state.revoke_watched_process_grant(agent.id());
            Ok(RuntimeToolResult {
                ok: true,
                payload: serde_json::json!({
                    "command": command,
                    "response": {
                        "type": "AgentGrantRevoked",
                        "agent": super::summary::summarize_meta_agent(agent),
                        "grant": grant,
                        "was_held": was_held,
                    },
                }),
            })
        })();
        result.unwrap_or_else(|error| meta_command_failure_result(command, error))
    }

    /// `agent children [agent]` lists everything below the caller, or below one of its descendants.
    pub(super) fn meta_agent_children_result(
        &self,
        session: &crate::session::RuntimeSession,
        caller: &crate::agent::AgentInstance,
        command: &str,
        args: &[String],
    ) -> RuntimeToolResult {
        let agents = self.runtime_state.session_agents(session.id());
        let root = match args {
            [] => caller.clone(),
            [reference] => {
                match crate::runtime::room_tool_admission::resolve_agent(
                    &agents,
                    caller.session_id(),
                    reference,
                )
                .cloned()
                {
                    Ok(root) if root.id() == caller.id() => root,
                    Ok(root) => {
                        if let Err(error) =
                            self.runtime_state.authorize_agent_control(caller, &root)
                        {
                            return meta_command_failure_result(command, error);
                        }
                        root
                    }
                    Err(error) => return meta_command_failure_result(command, error),
                }
            }
            _ => {
                return meta_command_failure_result(
                    command,
                    meta_command_error("usage: agent children [agent-ref]"),
                );
            }
        };
        // The caller's session comes from the store without its agents, tasks and wakes; the
        // activity that names what an agent waits on is read from the full snapshot.
        let activity = match self
            .runtime_state
            .session_agent_snapshot(session.id(), caller.id())
        {
            Ok((snapshot, _)) => self.runtime_state.agent_activity_for_session(&snapshot),
            Err(error) => return meta_command_failure_result(command, error),
        };
        let agents = self.runtime_state.list_agents();
        let mut seen = std::collections::HashSet::from([root.id().to_owned()]);
        let mut listed = Vec::new();
        let mut frontier = vec![(root.id().to_string(), 1_u32)];
        while let Some((parent_id, depth)) = frontier.pop() {
            for agent in agents
                .iter()
                .filter(|agent| agent.parent_agent_id() == Some(parent_id.as_str()))
            {
                if listed.len() == CHILDREN_LISTED_LIMIT {
                    break;
                }
                if !seen.insert(agent.id().to_owned()) {
                    continue;
                }
                let deadline = match self.runtime_state.get_agent_deadline(
                    crate::local::GetAgentDeadlineRequest {
                        session_id: agent.session_id().to_string(),
                        agent_id: agent.id().to_string(),
                    },
                ) {
                    Ok(LocalDaemonResponse::AgentDeadline { deadline }) => deadline,
                    Ok(_) => unreachable!("get_agent_deadline always returns a deadline response"),
                    Err(error) => return meta_command_failure_result(command, error),
                };
                let (state, failure) = match self.runtime_state.agent_inspection_status(
                    agent,
                    activity.get(agent.id()),
                    deadline.as_ref(),
                ) {
                    Ok(status) => status,
                    Err(error) => return meta_command_failure_result(command, error),
                };
                // One compact row: only what is set is listed; `agent get <agent>` has the rest.
                let row_activity = activity.get(agent.id());
                let mut row = serde_json::json!({
                    "id": agent.id(),
                    "alias": agent.alias(),
                    "state": state,
                });
                if parent_id != root.id() {
                    row["parent"] = parent_id.clone().into();
                }
                if let Some(failure) = failure {
                    row["failure"] = serde_json::json!(failure);
                }
                if row_activity.is_some_and(|activity| activity.busy) {
                    row["busy"] = true.into();
                }
                if let Some(deadline) = deadline {
                    row["deadline"] = serde_json::json!({
                        "state": deadline.state,
                        "ms": deadline.deadline_ms,
                    });
                }
                if let Some(wait) = row_activity.and_then(|activity| activity.liveness.wait_line())
                {
                    row["wait"] = wait.into();
                }
                if let Some(remote) = agent.remote_execution() {
                    row["worker_kernel_id"] = remote.worker_kernel_id.clone().into();
                }
                if self.runtime_state.holds_watched_process_grant(agent.id()) {
                    row["grants"] = serde_json::json!([WATCHED_PROCESS_GRANT]);
                }
                listed.push(row);
                frontier.push((agent.id().to_string(), depth + 1));
            }
        }
        RuntimeToolResult {
            ok: true,
            payload: serde_json::json!({
                "command": command,
                "response": {"type": "AgentChildren", "root": root.id(), "children": listed},
            }),
        }
    }
}

impl CommandRouter {
    /// The holder answers or passes a child decision; `answer --room` uses the holder path when
    /// the caller holds (or was offered) that room's decision, and owner room reach otherwise.
    /// Both routes settle the same kernel interaction.
    async fn dispatch_meta_child_decision_command(
        &self,
        session: &crate::session::RuntimeSession,
        caller: &crate::agent::AgentInstance,
        command: &str,
        tokens: &[String],
    ) -> Result<RuntimeToolResult, DaemonError> {
        use crate::runtime::state::ChildDecisionStatus;
        let mut args = tokens.get(2..).unwrap_or_default().to_vec();
        let mut room = None;
        if let Some(index) = args.iter().position(|arg| arg == "--room") {
            if tokens.get(1).map(String::as_str) != Some("answer")
                || index + 2 != args.len()
                || index < 2
            {
                return Ok(meta_command_failure_result(
                    command,
                    meta_command_error(
                        "usage: agent answer <interaction> <choice|text> [--room <room-id>]; agent pass stays in this room",
                    ),
                ));
            }
            room = args.pop();
            args.pop();
        }
        if args
            .iter()
            .any(|arg| matches!(arg.as_str(), "--room" | "--kernel" | "--machine"))
        {
            return Ok(meta_command_failure_result(
                command,
                meta_command_error(
                    "peer_decision_refused: cards on another kernel are unavailable; --room addresses rooms on this kernel",
                ),
            ));
        }
        let subcommand = tokens.get(1).map(String::as_str);
        if let Some(flag) = unrecognized_child_decision_flag(subcommand, &mut args) {
            return Ok(meta_command_failure_result(
                command,
                meta_command_error(format!(
                    "unknown flag `{flag}`: usage: agent answer <interaction> <choice|text> [--room <room-id>] | agent pass <interaction>"
                )),
            ));
        }
        if let Some(room) = room {
            if args.len() < 2 {
                return Ok(meta_command_failure_result(
                    command,
                    meta_command_error(
                        "usage: agent answer <interaction> <choice|text> [--room <room-id>]; agent pass stays in this room",
                    ),
                ));
            }
            if !self.runtime_state.caller_handles_room_child_decision(
                session.id(),
                caller.id(),
                &room,
                &args[0],
            ) {
                let result = self.runtime_state.answer_owner_room_card(
                    caller.id(),
                    &room,
                    &args[0],
                    &args[1..].join(" "),
                );
                return Ok(match result {
                    Ok(status) => {
                        let mut response =
                            serde_json::json!({"type": "ChildDecision", "status": status});
                        if status == ChildDecisionStatus::Dismissed {
                            response["agent_waiting"] = true.into();
                        }
                        RuntimeToolResult {
                            ok: matches!(
                                status,
                                ChildDecisionStatus::Answered | ChildDecisionStatus::Dismissed
                            ),
                            payload: serde_json::json!({"command":super::result::redacted_meta_command_for_payload(command),"response":response}),
                        }
                    }
                    Err(error) => meta_command_failure_result(command, error),
                });
            }
        }
        let status = match (tokens.get(1).map(String::as_str), args.as_slice()) {
            (Some("answer"), [interaction, answer @ ..]) if !answer.is_empty() => {
                self.runtime_state
                    .answer_child_decision(
                        session.id(),
                        caller.id(),
                        interaction,
                        &answer.join(" "),
                    )
                    .await?
            }
            (Some("pass"), [interaction]) => {
                self.runtime_state
                    .pass_child_decision(session.id(), caller.id(), interaction)
                    .await?
            }
            (Some("withdraw"), [interaction]) => {
                let status = self
                    .runtime_state
                    .withdraw_agent_card(session.id(), caller.id(), interaction)
                    .await?;
                return Ok(RuntimeToolResult {
                    ok: matches!(
                        status,
                        crate::runtime::state::WithdrawCardStatus::Withdrawn
                            | crate::runtime::state::WithdrawCardStatus::AlreadyClosed
                    ),
                    payload: serde_json::json!({
                        "command": super::result::redacted_meta_command_for_payload(command),
                        "response": {
                            "type": "CardWithdraw",
                            "interaction_id": interaction,
                            "status": status,
                        },
                    }),
                });
            }
            _ => {
                return Ok(meta_command_failure_result(
                    command,
                    meta_command_error(
                        "usage: agent answer <interaction> <choice|text> | agent pass <interaction> | agent withdraw <interaction>",
                    ),
                ));
            }
        };
        let mut response = serde_json::json!({"type": "ChildDecision", "status": status});
        if status == ChildDecisionStatus::Dismissed {
            response["agent_waiting"] = true.into();
        }
        Ok(RuntimeToolResult {
            ok: matches!(
                status,
                ChildDecisionStatus::Answered
                    | ChildDecisionStatus::Dismissed
                    | ChildDecisionStatus::Passed
            ),
            payload: serde_json::json!({
                "command": super::result::redacted_meta_command_for_payload(command),
                "response": response,
            }),
        })
    }
}

/// Returns the first unrecognized flag in `agent answer` / `agent pass` arguments so flag typos
/// report a clear usage error instead of treating the flag as an interaction id (`unknown_interaction`).
/// Supports an optional `--` separator after `<interaction>` when free text must start with `--`.
fn unrecognized_child_decision_flag(
    subcommand: Option<&str>,
    args: &mut Vec<String>,
) -> Option<String> {
    if let Some(first) = args.first().filter(|arg| arg.starts_with('-')) {
        return Some(first.clone());
    }
    match subcommand {
        Some("answer") => {
            if args.get(1).map(String::as_str) == Some("--") {
                args.remove(1);
                return None;
            }
            args.iter()
                .skip(1)
                .find(|arg| arg.starts_with("--"))
                .cloned()
        }
        Some("pass" | "withdraw") => args.iter().find(|arg| arg.starts_with('-')).cloned(),
        _ => None,
    }
}
