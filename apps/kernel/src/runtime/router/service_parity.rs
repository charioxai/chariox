//! CommandRouter dispatch for service parity agent tools (Rows 1139–1141).
//! Each tool executes the same `LocalDaemonRequest` the person's UI button uses, locally or on
//! another kernel of the owner via `kernel_gateway::forward_audited`.
use super::*;
use crate::error::DaemonError;
use crate::local::{
    ApproveRemoteMachineRequest, CreateWorkspaceDirectoryRequest, ForgetGatewayKernelRequest,
    ForgetRemoteMachineRequest, GetKernelResourceTelemetryRequest, GetMachineRoomResourcesRequest,
    GetManagedContextLaunchTargetRequest, GetManagedContextTransferStatusRequest, InboxCardChange,
    InboxCardFilter, ListNotificationSubscriptionsRequest, ListProviderProcessesRequest,
    ListRemoteMachinesRequest, ListSessionsRequest, LocalDaemonRequest,
    NotificationSubscriptionChange, PersonInboxOrigin, ReadNotificationTraceRequest,
    RemoveNotificationSubscriptionRequest, RunSessionProcessRemotelyRequest,
    SetInboxCardStateRequest, SetInboxMuteRequest, StartManagedContextTransferRequest,
    StartSessionProcessNowRequest, StopSessionProcessesRequest, TeardownProviderProcessesRequest,
    TestNotificationSubscriptionRequest, UpdateNotificationSubscriptionRequest,
};
use crate::runtime::process_resources::ProcessControlTarget;
use crate::runtime::state::reach::ReachCaller;
use crate::runtime::state::service_parity_tools::{
    FilesManageAction, FilesManageArgs, MachinesManageAction, MachinesManageArgs,
    NotificationsAction, NotificationsArgs, FILES_MANAGE, MACHINES_MANAGE, NOTIFICATIONS,
};
use crate::transport::runtime_tools::RuntimeToolResult;

fn bad_args(tool: &'static str, detail: impl std::fmt::Display) -> DaemonError {
    DaemonError::LocalTransport {
        operation: tool,
        message: format!("invalid arguments: {detail}"),
    }
}

fn require_non_empty(
    tool: &'static str,
    field: &str,
    value: Option<String>,
) -> Result<String, DaemonError> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad_args(tool, format!("`{field}` is required")))
}

/// `show` and `act` take exactly one of `card_ids`.
fn one_card(card_ids: Option<Vec<String>>) -> Result<String, DaemonError> {
    match require_non_empty_list(NOTIFICATIONS, "card_ids", card_ids)?.as_slice() {
        [card_id] => Ok(card_id.clone()),
        _ => Err(bad_args(
            NOTIFICATIONS,
            "`card_ids` names one card for show and act",
        )),
    }
}

fn require_non_empty_list(
    tool: &'static str,
    field: &str,
    value: Option<Vec<String>>,
) -> Result<Vec<String>, DaemonError> {
    let items: Vec<String> = value
        .unwrap_or_default()
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if items.is_empty() {
        return Err(bad_args(
            tool,
            format!("`{field}` must name at least one item"),
        ));
    }
    Ok(items)
}

impl CommandRouter {
    pub(super) async fn dispatch_owner_parity_request(
        &self,
        reach: &ReachCaller,
        tool: &'static str,
        machine: Option<&str>,
        request: LocalDaemonRequest,
    ) -> Result<serde_json::Value, DaemonError> {
        let machine = machine.map(str::trim).filter(|m| !m.is_empty());
        match machine {
            Some(kernel) => {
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
                    operation: tool,
                    message: failure.message(),
                })
            }
            None => self.dispatch_as_owner_agent(reach, request).await,
        }
    }

    pub(super) async fn dispatch_service_parity_tool(
        &self,
        run_id: &str,
        canonical_tool: &'static str,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let reach = self.runtime_state.reach_caller_for_run(run_id)?;
        let room_id = self.runtime_state.reach_agent_session_id(&reach.agent_id);
        if let Some(session_id) = room_id.as_deref() {
            if let Ok(session) = self.runtime_state.owned_session_for_parity(session_id) {
                if self
                    .runtime_state
                    .active_prompt_is_completion_check(&session, &reach.agent_id)
                {
                    return Err(crate::durable_state::agent_lifecycle::error(
                        "completion_check cannot run tools",
                    ));
                }
            }
        }
        let outcome: Result<RuntimeToolResult, DaemonError> = match canonical_tool {
            FILES_MANAGE => self.parity_files_manage(&reach, arguments).await,
            NOTIFICATIONS => self
                .parity_notifications(&reach, arguments)
                .await
                .map(|payload| RuntimeToolResult { ok: true, payload }),
            MACHINES_MANAGE => self
                .parity_machines_manage(&reach, arguments)
                .await
                .map(|payload| RuntimeToolResult { ok: true, payload }),
            _ => Err(bad_args(canonical_tool, "unknown service parity tool")),
        };
        let mut result = match outcome {
            Ok(result) => result,
            Err(mut error) => {
                if let Some(session_id) = room_id.as_deref() {
                    error = self.runtime_state.scrub_parity_error(session_id, error);
                }
                return Err(error);
            }
        };
        if let Some(session_id) = room_id.as_deref() {
            result = self.runtime_state.scrub_parity_result(session_id, result)?;
        }
        Ok(result)
    }

    async fn parity_files_manage(
        &self,
        reach: &ReachCaller,
        arguments: serde_json::Value,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let args: FilesManageArgs =
            serde_json::from_value(arguments).map_err(|e| bad_args(FILES_MANAGE, e))?;
        match args.action {
            FilesManageAction::Mkdir => {
                let raw = require_non_empty(FILES_MANAGE, "path", args.path)?;
                if !raw.starts_with('/') && !raw.starts_with("~/") {
                    return Err(bad_args(
                        FILES_MANAGE,
                        "path must be absolute or start with ~/",
                    ));
                }
                let machine = args
                    .machine
                    .as_deref()
                    .map(str::trim)
                    .filter(|m| !m.is_empty());
                if machine.is_none() {
                    let guard = self.runtime_state.machine_state_guard();
                    let resolved = match raw.strip_prefix("~/") {
                        Some(rest) => std::env::var_os("HOME")
                            .map(std::path::PathBuf::from)
                            .ok_or_else(|| {
                                bad_args(FILES_MANAGE, "HOME is not set; pass an absolute path")
                            })?
                            .join(rest),
                        None => std::path::PathBuf::from(&raw),
                    };
                    guard
                        .check(&resolved)
                        .map_err(|msg| DaemonError::MachineRequest {
                            code: "file_state_protected".into(),
                            message: msg,
                        })?;
                }
                let payload = self
                    .dispatch_owner_parity_request(
                        reach,
                        FILES_MANAGE,
                        machine,
                        LocalDaemonRequest::CreateWorkspaceDirectory(
                            CreateWorkspaceDirectoryRequest { path: raw },
                        ),
                    )
                    .await?;
                Ok(RuntimeToolResult { ok: true, payload })
            }
            FilesManageAction::Move => {
                let source = require_non_empty(FILES_MANAGE, "source", args.source)?;
                let destination_folder =
                    require_non_empty(FILES_MANAGE, "destination_folder", args.destination_folder)?;
                let source_machine = args.source_machine.or_else(|| args.machine.clone());
                let destination_machine = args.destination_machine.or(args.machine);
                self.runtime_state
                    .files_move_for_agent(
                        &reach.agent_id,
                        crate::runtime::state::machine_files_tools::FilesMoveRequest {
                            source_machine,
                            source_path: source,
                            destination_machine,
                            destination_folder,
                            name: args.name,
                            conflict: args.conflict,
                            wait_seconds: args.wait_seconds,
                        },
                    )
                    .await
            }
            FilesManageAction::EmptyTrash => {
                if args
                    .machine
                    .as_deref()
                    .is_some_and(|m| !m.trim().is_empty())
                {
                    return Err(bad_args(
                        FILES_MANAGE,
                        "`empty_trash` runs on this machine only",
                    ));
                }
                Ok(self
                    .runtime_state
                    .files_empty_trash_paths(args.trash_paths)
                    .await)
            }
        }
    }

    async fn parity_notifications(
        &self,
        reach: &ReachCaller,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, DaemonError> {
        let args: NotificationsArgs =
            serde_json::from_value(arguments).map_err(|e| bad_args(NOTIFICATIONS, e))?;
        let machine = args
            .machine
            .as_deref()
            .map(str::trim)
            .filter(|machine| !machine.is_empty());
        // Without a machine, a card is changed on the machine that holds it.
        let anywhere = |change| (machine.is_none()).then_some(change);
        let roaming = match args.action {
            NotificationsAction::MarkRead => anywhere(InboxCardChange::Read { read: true }),
            NotificationsAction::MarkUnread => anywhere(InboxCardChange::Read { read: false }),
            NotificationsAction::Dismiss => anywhere(InboxCardChange::Dismiss {}),
            NotificationsAction::Snooze => anywhere(InboxCardChange::Snooze {
                until_ms: args.until_ms,
            }),
            _ => None,
        };
        if let Some(change) = roaming {
            let card_ids = require_non_empty_list(NOTIFICATIONS, "card_ids", args.card_ids)?;
            return self.inbox_change(reach, card_ids, change).await;
        }
        let request = match args.action {
            NotificationsAction::ListInbox => {
                let filter = InboxCardFilter {
                    origin: args.origin,
                    app_id: args.app_id,
                    section: args.section,
                    unread: args.unread,
                    card_ids: Vec::new(),
                    snoozed: args.snoozed,
                };
                return self.inbox_list(reach, machine, filter).await;
            }
            NotificationsAction::Show => {
                let card_id = one_card(args.card_ids)?;
                return self.inbox_show(reach, machine, &card_id).await;
            }
            NotificationsAction::Act => {
                let card_id = one_card(args.card_ids)?;
                let choice = require_non_empty(NOTIFICATIONS, "choice", args.choice)?;
                return self
                    .inbox_act(reach, machine, &card_id, &choice, args.reply)
                    .await;
            }
            NotificationsAction::ClearGroup => {
                let group = require_non_empty(NOTIFICATIONS, "group", args.group)?;
                return self.inbox_clear_group(reach, machine, &group).await;
            }
            NotificationsAction::MarkRead => {
                LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
                    card_ids: require_non_empty_list(NOTIFICATIONS, "card_ids", args.card_ids)?,
                    change: InboxCardChange::Read { read: true },
                })
            }
            NotificationsAction::MarkUnread => {
                LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
                    card_ids: require_non_empty_list(NOTIFICATIONS, "card_ids", args.card_ids)?,
                    change: InboxCardChange::Read { read: false },
                })
            }
            NotificationsAction::Snooze => {
                LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
                    card_ids: require_non_empty_list(NOTIFICATIONS, "card_ids", args.card_ids)?,
                    change: InboxCardChange::Snooze {
                        until_ms: args.until_ms,
                    },
                })
            }
            NotificationsAction::Dismiss => {
                LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
                    card_ids: require_non_empty_list(NOTIFICATIONS, "card_ids", args.card_ids)?,
                    change: InboxCardChange::Dismiss {},
                })
            }
            NotificationsAction::Mute | NotificationsAction::Unmute => {
                let session_id = require_non_empty(NOTIFICATIONS, "session_id", args.session_id)?;
                let agent_id = require_non_empty(NOTIFICATIONS, "agent_id", args.agent_id)?;
                LocalDaemonRequest::SetInboxMute(SetInboxMuteRequest {
                    origin: PersonInboxOrigin {
                        session_id,
                        agent_id,
                    },
                    muted: matches!(args.action, NotificationsAction::Mute),
                })
            }
            NotificationsAction::ListSubscriptions => {
                LocalDaemonRequest::ListNotificationSubscriptions(
                    ListNotificationSubscriptionsRequest,
                )
            }
            NotificationsAction::SetMode => {
                let subscription_id =
                    require_non_empty(NOTIFICATIONS, "subscription_id", args.subscription_id)?;
                let mode = args
                    .mode
                    .ok_or_else(|| bad_args(NOTIFICATIONS, "`mode` is required"))?;
                LocalDaemonRequest::UpdateNotificationSubscription(
                    UpdateNotificationSubscriptionRequest {
                        subscription_id,
                        change: NotificationSubscriptionChange::Mode { mode },
                    },
                )
            }
            NotificationsAction::Pause | NotificationsAction::Resume => {
                let subscription_id =
                    require_non_empty(NOTIFICATIONS, "subscription_id", args.subscription_id)?;
                LocalDaemonRequest::UpdateNotificationSubscription(
                    UpdateNotificationSubscriptionRequest {
                        subscription_id,
                        change: NotificationSubscriptionChange::Paused {
                            paused: matches!(args.action, NotificationsAction::Pause),
                        },
                    },
                )
            }
            NotificationsAction::SetSubscriber => {
                let subscription_id =
                    require_non_empty(NOTIFICATIONS, "subscription_id", args.subscription_id)?;
                let agent_id = require_non_empty(NOTIFICATIONS, "agent_id", args.agent_id)?;
                LocalDaemonRequest::UpdateNotificationSubscription(
                    UpdateNotificationSubscriptionRequest {
                        subscription_id,
                        change: NotificationSubscriptionChange::Subscriber { agent_id },
                    },
                )
            }
            NotificationsAction::Test => {
                let subscription_id =
                    require_non_empty(NOTIFICATIONS, "subscription_id", args.subscription_id)?;
                LocalDaemonRequest::TestNotificationSubscription(
                    TestNotificationSubscriptionRequest { subscription_id },
                )
            }
            NotificationsAction::Trace => {
                let subscription_id =
                    require_non_empty(NOTIFICATIONS, "subscription_id", args.subscription_id)?;
                LocalDaemonRequest::ReadNotificationTrace(ReadNotificationTraceRequest {
                    subscription_id,
                })
            }
            NotificationsAction::Remove => {
                let subscription_id =
                    require_non_empty(NOTIFICATIONS, "subscription_id", args.subscription_id)?;
                LocalDaemonRequest::RemoveNotificationSubscription(
                    RemoveNotificationSubscriptionRequest { subscription_id },
                )
            }
        };
        self.dispatch_owner_parity_request(reach, NOTIFICATIONS, machine, request)
            .await
    }

    async fn parity_machines_manage(
        &self,
        reach: &ReachCaller,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, DaemonError> {
        let args: MachinesManageArgs =
            serde_json::from_value(arguments).map_err(|e| bad_args(MACHINES_MANAGE, e))?;
        let machine = args
            .machine
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty());
        match args.action {
            MachinesManageAction::ListProcesses => {
                let telemetry = match self
                    .dispatch_owner_parity_request(
                        reach,
                        MACHINES_MANAGE,
                        machine,
                        LocalDaemonRequest::GetKernelResourceTelemetry(
                            GetKernelResourceTelemetryRequest,
                        ),
                    )
                    .await
                {
                    Ok(value) => value,
                    Err(error) => serde_json::json!({ "unavailable": error.to_string() }),
                };
                let provider_processes = self
                    .dispatch_owner_parity_request(
                        reach,
                        MACHINES_MANAGE,
                        machine,
                        LocalDaemonRequest::ListProviderProcesses(ListProviderProcessesRequest {
                            provider: args.provider,
                        }),
                    )
                    .await?;
                let session_ids: Vec<String> =
                    if let Some(session_id) = args.session_id.filter(|s| !s.trim().is_empty()) {
                        vec![session_id.trim().to_string()]
                    } else {
                        let listed = self
                            .dispatch_owner_parity_request(
                                reach,
                                MACHINES_MANAGE,
                                machine,
                                LocalDaemonRequest::ListSessions(ListSessionsRequest),
                            )
                            .await?;
                        listed
                            .pointer("/SessionsListed/sessions")
                            .and_then(serde_json::Value::as_array)
                            .map(|sessions| {
                                sessions
                                    .iter()
                                    .filter_map(|s| s.get("id").and_then(serde_json::Value::as_str))
                                    .map(str::to_string)
                                    .collect()
                            })
                            .unwrap_or_default()
                    };
                let mut rooms = Vec::with_capacity(session_ids.len());
                for session_id in session_ids {
                    if let Ok(resources) = self
                        .dispatch_owner_parity_request(
                            reach,
                            MACHINES_MANAGE,
                            machine,
                            LocalDaemonRequest::GetMachineRoomResources(
                                GetMachineRoomResourcesRequest {
                                    session_id: session_id.clone(),
                                },
                            ),
                        )
                        .await
                    {
                        rooms.push(serde_json::json!({
                            "session_id": session_id,
                            "resources": resources,
                        }));
                    }
                }
                Ok(serde_json::json!({
                    "telemetry": telemetry,
                    "provider_processes": provider_processes,
                    "rooms": rooms,
                }))
            }
            MachinesManageAction::StopProcesses => {
                let session_id = require_non_empty(MACHINES_MANAGE, "session_id", args.session_id)?;
                let target = match (
                    args.process_id.filter(|s| !s.trim().is_empty()),
                    args.agent_id.filter(|s| !s.trim().is_empty()),
                ) {
                    (Some(process_id), None) => ProcessControlTarget::Process {
                        process_id: process_id.trim().to_string(),
                    },
                    (None, Some(agent_id)) => ProcessControlTarget::Agent {
                        agent_id: agent_id.trim().to_string(),
                    },
                    _ => {
                        return Err(bad_args(
                            MACHINES_MANAGE,
                            "provide exactly one of `process_id` or `agent_id`",
                        ))
                    }
                };
                self.dispatch_owner_parity_request(
                    reach,
                    MACHINES_MANAGE,
                    machine,
                    LocalDaemonRequest::StopSessionProcesses(StopSessionProcessesRequest {
                        session_id,
                        target,
                    }),
                )
                .await
            }
            MachinesManageAction::StartProcessNow => {
                let session_id = require_non_empty(MACHINES_MANAGE, "session_id", args.session_id)?;
                let process_id = require_non_empty(MACHINES_MANAGE, "process_id", args.process_id)?;
                self.dispatch_owner_parity_request(
                    reach,
                    MACHINES_MANAGE,
                    machine,
                    LocalDaemonRequest::StartSessionProcessNow(StartSessionProcessNowRequest {
                        session_id,
                        process_id,
                    }),
                )
                .await
            }
            MachinesManageAction::RunProcessRemotely => {
                let session_id = require_non_empty(MACHINES_MANAGE, "session_id", args.session_id)?;
                let process_id = require_non_empty(MACHINES_MANAGE, "process_id", args.process_id)?;
                self.dispatch_owner_parity_request(
                    reach,
                    MACHINES_MANAGE,
                    machine,
                    LocalDaemonRequest::RunSessionProcessRemotely(
                        RunSessionProcessRemotelyRequest {
                            session_id,
                            process_id,
                            kernel: args.destination_machine,
                        },
                    ),
                )
                .await
            }
            MachinesManageAction::TeardownProviders => {
                self.dispatch_owner_parity_request(
                    reach,
                    MACHINES_MANAGE,
                    machine,
                    LocalDaemonRequest::TeardownProviderProcesses(
                        TeardownProviderProcessesRequest {
                            provider: args.provider,
                            force: args.force,
                        },
                    ),
                )
                .await
            }
            MachinesManageAction::CopyContext => {
                if args.ticket.is_some() == args.owner_managed.is_some() {
                    return Err(bad_args(
                        MACHINES_MANAGE,
                        "provide exactly one of `ticket` or `owner_managed`",
                    ));
                }
                // `owner_managed` transfers require `interactive: true` so the kernel runs its
                // native owner confirmation and Vault unlock gate; `ticket` transfers stay
                // non-interactive and preserve Vault-locked refusals.
                let interactive = args.owner_managed.is_some();
                self.dispatch_owner_parity_request(
                    reach,
                    MACHINES_MANAGE,
                    machine,
                    LocalDaemonRequest::StartManagedContextTransfer(Box::new(
                        StartManagedContextTransferRequest {
                            ticket: args.ticket,
                            owner_managed: args.owner_managed,
                            interactive,
                            launch_id: args.launch_id,
                        },
                    )),
                )
                .await
            }
            MachinesManageAction::CopyContextStatus => {
                let context_id = require_non_empty(MACHINES_MANAGE, "context_id", args.context_id)?;
                self.dispatch_owner_parity_request(
                    reach,
                    MACHINES_MANAGE,
                    machine,
                    LocalDaemonRequest::GetManagedContextTransferStatus(
                        GetManagedContextTransferStatusRequest { context_id },
                    ),
                )
                .await
            }
            MachinesManageAction::CopyContextTarget => {
                let context_id = require_non_empty(MACHINES_MANAGE, "context_id", args.context_id)?;
                let plan_digest =
                    require_non_empty(MACHINES_MANAGE, "plan_digest", args.plan_digest)?;
                self.dispatch_owner_parity_request(
                    reach,
                    MACHINES_MANAGE,
                    machine,
                    LocalDaemonRequest::GetManagedContextLaunchTarget(
                        GetManagedContextLaunchTargetRequest {
                            context_id,
                            plan_digest,
                        },
                    ),
                )
                .await
            }
            MachinesManageAction::ListRemote => {
                self.dispatch_owner_parity_request(
                    reach,
                    MACHINES_MANAGE,
                    machine,
                    LocalDaemonRequest::ListRemoteMachines(ListRemoteMachinesRequest),
                )
                .await
            }
            MachinesManageAction::Forget => {
                let machine_ref =
                    require_non_empty(MACHINES_MANAGE, "machine_ref", args.machine_ref)?;
                self.dispatch_owner_parity_request(
                    reach,
                    MACHINES_MANAGE,
                    machine,
                    LocalDaemonRequest::ForgetRemoteMachine(ForgetRemoteMachineRequest {
                        machine_ref,
                    }),
                )
                .await
            }
            MachinesManageAction::UndoForget => {
                let machine_ref =
                    require_non_empty(MACHINES_MANAGE, "machine_ref", args.machine_ref)?;
                self.dispatch_owner_parity_request(
                    reach,
                    MACHINES_MANAGE,
                    machine,
                    LocalDaemonRequest::ApproveRemoteMachine(ApproveRemoteMachineRequest {
                        machine_ref,
                    }),
                )
                .await
            }
            MachinesManageAction::ForgetGateway => {
                let name = require_non_empty(MACHINES_MANAGE, "name", args.name)?;
                self.dispatch_owner_parity_request(
                    reach,
                    MACHINES_MANAGE,
                    machine,
                    LocalDaemonRequest::ForgetGatewayKernel(ForgetGatewayKernelRequest { name }),
                )
                .await
            }
        }
    }
}
