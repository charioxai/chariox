//! `workflow run <workflow-ref> <endpoint-ref> [prompt] --room <room> [--kernel <kernel> | --machine <machine>]`:
//! starts a workflow in another room on this kernel or on another kernel of the same owner.
//! Same-room starts without `--room` / `--kernel` / `--machine` stay on the unchanged local path.
use super::request::meta_kernel_command;
use super::result::{meta_command_error, meta_command_failure_result, meta_command_success_result};
use super::*;

pub(super) const WORKFLOW_RUN_PLACED_USAGE: &str = "usage: workflow run <workflow-ref> <endpoint-ref> [prompt] [--room <room> [--kernel <kernel>|--machine <machine>]]";

struct PlacedWorkflowRunArgs<'a> {
    workflow_ref: &'a str,
    endpoint_ref: &'a str,
    prompt: Option<String>,
    room: &'a str,
    kernel: Option<&'a str>,
}

fn parse_placed_workflow_run_args<'a>(
    args: &'a [String],
) -> Result<PlacedWorkflowRunArgs<'a>, DaemonError> {
    let mut positional: Vec<&'a str> = Vec::new();
    let mut room: Option<&'a str> = None;
    let mut kernel: Option<&'a str> = None;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--room" if room.is_none() => {
                let value = iter
                    .next()
                    .ok_or_else(|| meta_command_error(WORKFLOW_RUN_PLACED_USAGE))?;
                if value.starts_with("--") || value.trim().is_empty() {
                    return Err(meta_command_error(WORKFLOW_RUN_PLACED_USAGE));
                }
                room = Some(value.as_str());
            }
            "--kernel" | "--machine" if kernel.is_none() => {
                let value = iter
                    .next()
                    .ok_or_else(|| meta_command_error(WORKFLOW_RUN_PLACED_USAGE))?;
                if value.starts_with("--") || value.trim().is_empty() {
                    return Err(meta_command_error(WORKFLOW_RUN_PLACED_USAGE));
                }
                kernel = Some(value.as_str());
            }
            other if other.starts_with("--") => {
                return Err(meta_command_error(WORKFLOW_RUN_PLACED_USAGE));
            }
            other => positional.push(other),
        }
    }
    let Some(room) = room else {
        return Err(meta_command_error(WORKFLOW_RUN_PLACED_USAGE));
    };
    if positional.len() < 2 {
        return Err(meta_command_error(WORKFLOW_RUN_PLACED_USAGE));
    }
    let workflow_ref = positional[0];
    let endpoint_ref = positional[1];
    let prompt = (positional.len() > 2).then(|| positional[2..].join(" "));
    Ok(PlacedWorkflowRunArgs {
        workflow_ref,
        endpoint_ref,
        prompt,
        room,
        kernel,
    })
}

fn peer_workflow_start_request_id(
    session: &crate::session::RuntimeSession,
    caller: &crate::agent::AgentInstance,
    kernel: &str,
    parsed: &PlacedWorkflowRunArgs<'_>,
) -> String {
    if let Some(prompt) = session.active_prompt_for_agent(caller.id()) {
        use sha2::{Digest, Sha256};
        let call = serde_json::json!([
            caller.id(),
            prompt.id(),
            kernel,
            parsed.room,
            parsed.workflow_ref,
            parsed.endpoint_ref,
            parsed.prompt.as_deref(),
        ]);
        let digest = Sha256::digest(call.to_string());
        let mut hex = String::with_capacity(32);
        for byte in &digest[..16] {
            use std::fmt::Write;
            let _ = write!(&mut hex, "{byte:02x}");
        }
        format!("wf-start-{hex}")
    } else {
        static PEER_WORKFLOW_START_FALLBACK_SEQ: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(1);
        let seq =
            PEER_WORKFLOW_START_FALLBACK_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("wf-start-{}-{seq}", crate::session::unix_epoch_ms())
    }
}

impl CommandRouter {
    /// A `workflow run` / `workflow start` that names `--room` / `--kernel` / `--machine`;
    /// `None` when no placement flag is present so same-room starts stay on the local path.
    pub(super) async fn dispatch_workflow_run_placed(
        &self,
        provider_run: Option<&crate::provider::RuntimeProviderRun>,
        session: &crate::session::RuntimeSession,
        caller: &crate::agent::AgentInstance,
        command: &str,
        tokens: &[String],
    ) -> Option<RuntimeToolResult> {
        if tokens.first().map(String::as_str) != Some("workflow")
            || !matches!(tokens.get(1).map(String::as_str), Some("run" | "start"))
            || (tokens.get(1).map(String::as_str) == Some("run")
                && tokens.get(2).map(String::as_str) == Some("get"))
        {
            return None;
        }
        let args = tokens.get(2..).unwrap_or_default();
        if !args
            .iter()
            .any(|arg| matches!(arg.as_str(), "--room" | "--kernel" | "--machine"))
        {
            return None;
        }
        let result = async {
            let parsed = parse_placed_workflow_run_args(args)?;
            let resolved_kernel = match parsed.kernel {
                Some(kernel) => self.runtime_state.resolve_peer_kernel(kernel).await?,
                None => None,
            };
            if let Some(kernel) = resolved_kernel {
                let request_id = peer_workflow_start_request_id(session, caller, &kernel, &parsed);
                let started = self
                    .runtime_state
                    .start_room_workflow_on_peer(
                        caller,
                        crate::runtime::state::peer_agent_outbound::PeerRoomWorkflowStart {
                            kernel: &kernel,
                            room: parsed.room,
                            workflow_ref: parsed.workflow_ref,
                            endpoint_ref: parsed.endpoint_ref,
                            prompt: parsed.prompt,
                            request_id,
                        },
                    )
                    .await?;
                let response_type = match started.disposition.as_str() {
                    "enqueued" => "WorkflowPromptEnqueued",
                    "entry_accepted" => "WorkflowEntryAccepted",
                    _ => "WorkflowRunInvoked",
                };
                return Ok(RuntimeToolResult {
                    ok: true,
                    payload: serde_json::json!({
                        "command": command,
                        "response": {
                            "type": response_type,
                            "kernel": started.kernel_id,
                            "room": started.room,
                            "workflow_run_id": started.workflow_run_id,
                            "disposition": started.disposition,
                            "duplicate": started.duplicate,
                            "queued_prompt_id": started.queued_prompt_id,
                            "queue_id": started.queue_id,
                            "workflow": {
                                "id": started.workflow_id,
                                "alias": started.workflow_alias,
                            },
                            "endpoint": {
                                "id": started.endpoint_id,
                                "alias": started.endpoint_alias,
                            },
                            "workflow_run": {
                                "id": started.workflow_run_id,
                                "status": started.status,
                            },
                        },
                    }),
                });
            }
            // Same machine: resolve another room of the same owner (guests cannot leave their room).
            if self.runtime_state.drives_as_room_guest(session, caller) {
                let target_room = self
                    .runtime_state
                    .resolve_session_ref_id(parsed.room, None)
                    .await
                    .ok();
                if target_room.as_deref() != Some(session.id()) {
                    return Err(crate::runtime::room_tool_admission::denied(
                        "that Room is not available: pick one of your own Rooms",
                    ));
                }
            }
            let target_room_id = self
                .runtime_state
                .admit_room_peer_workflow_start(session.owner_user_id(), parsed.room)
                .map_err(|_| {
                    crate::runtime::room_tool_admission::denied(
                        "that Room is not available: pick one of your own Rooms",
                    )
                })?;
            let request =
                LocalDaemonRequest::InvokeWorkflowEndpoint(InvokeWorkflowEndpointRequest {
                    session_id: target_room_id.clone(),
                    workflow_ref: parsed.workflow_ref.to_string(),
                    endpoint_ref: parsed.endpoint_ref.to_string(),
                    queue_ref: None,
                    prompt: parsed.prompt,
                    publication_invocation: None,
                });
            let kernel_command = if target_room_id == session.id() {
                meta_kernel_command(provider_run, caller, &request)
            } else {
                let creator = self
                    .runtime_state
                    .room_member_user_id(&target_room_id, session.owner_user_id());
                let source = crate::runtime::command::KernelCommandSource::DaemonBackground;
                let kernel_caller = crate::runtime::command::KernelCaller {
                    user_id: Some(creator),
                    ..crate::runtime::command::KernelCaller::for_source(&source)
                };
                static LOCAL_CROSS_ROOM_WORKFLOW_SEQ: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(1);
                let seq = LOCAL_CROSS_ROOM_WORKFLOW_SEQ
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                crate::runtime::command::KernelCommand::from_local_request_with_caller(
                    format!(
                        "room-workflow-start-{}-{seq}",
                        crate::session::unix_epoch_ms()
                    ),
                    source,
                    kernel_caller,
                    None,
                    None,
                    &request,
                )
            };
            let response = Box::pin(self.dispatch(kernel_command, request)).await?;
            Ok(meta_command_success_result(
                command,
                &response,
                session,
                caller,
                self.runtime_state.room_agent_tools_enabled(),
            ))
        }
        .await;
        Some(match result {
            Ok(result) => result,
            Err(error) => meta_command_failure_result(command, error),
        })
    }
}
