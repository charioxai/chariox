// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! CommandRouter dispatch for the service parity room commands (Rows 1139–1141).
//! Each command executes the same `LocalDaemonRequest` the person's UI button uses, locally or on
//! another kernel of the owner via `kernel_gateway::forward_audited`.
use super::*;
use crate::error::DaemonError;
use crate::local::{
    ApproveRemoteMachineRequest, CreateFolderSyncRequest, CreateWorkspaceDirectoryRequest,
    ForgetGatewayKernelRequest, ForgetRemoteMachineRequest, GetFolderSyncStatusRequest,
    GetKernelResourceTelemetryRequest, GetMachineRoomResourcesRequest,
    GetManagedContextLaunchTargetRequest, GetManagedContextTransferStatusRequest, InboxCardChange,
    InboxCardFilter, ListFolderSyncsRequest, ListNotificationSubscriptionsRequest,
    ListProviderProcessesRequest, ListRemoteMachinesRequest, ListSessionsRequest,
    LocalDaemonRequest, NotificationSubscriptionChange, PersonInboxOrigin,
    ReadNotificationTraceRequest, RemoveFolderSyncRequest, RemoveNotificationSubscriptionRequest,
    RunSessionProcessRemotelyRequest, SetFolderSyncPausedRequest, SetInboxCardStateRequest,
    SetInboxMuteRequest, StartManagedContextTransferRequest, StartSessionProcessNowRequest,
    StopSessionProcessesRequest, TeardownProviderProcessesRequest,
    TestNotificationSubscriptionRequest, UpdateNotificationSubscriptionRequest,
};
use crate::runtime::process_resources::ProcessControlTarget;
use crate::runtime::state::archived_rooms_tools::ARCHIVED_ROOMS;
use crate::runtime::state::reach::ReachCaller;
use crate::runtime::state::service_parity_tools::{
    CardsArgs, FilesCommand, FolderSyncArgs, MachinesCommand, NotificationsCommand, ProcessArgs,
    SubscriptionArgs, TrashSelection, FILES, MACHINES, NOTIFICATIONS,
};
use crate::runtime::state::voice_slices_tools::{SLICES, VOICE};
use crate::transport::runtime_tools::RuntimeToolResult;

pub(super) fn bad_args(tool: &'static str, detail: impl std::fmt::Display) -> DaemonError {
    DaemonError::LocalTransport {
        operation: tool,
        message: format!("invalid arguments: {detail}"),
    }
}

pub(super) fn require_non_empty(
    tool: &'static str,
    field: &str,
    value: Option<String>,
) -> Result<String, DaemonError> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad_args(tool, format!("`{field}` is required")))
}

fn non_empty(tool: &'static str, field: &str, value: String) -> Result<String, DaemonError> {
    require_non_empty(tool, field, Some(value))
}

/// A named machine, process or agent; blank means none.
fn machine_arg(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn one_card(card_ids: Vec<String>) -> Result<String, DaemonError> {
    match require_non_empty_list(NOTIFICATIONS, "card_ids", Some(card_ids))?.as_slice() {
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
                    .wait_and_authorize_reach(&reach.id, &request, true)
                    .await?;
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
        // Row 3317: files, machines, slices, voice and the Inbox are the owner's, not the Room's. Which voice speaks is no
        // secret in the Room.
        let reads_the_voice = canonical_tool == VOICE && arguments["action"] == "get";
        if reach.guest.is_some() && !reads_the_voice {
            return Err(crate::runtime::kernel_access::Refusal::GuestsTurn.error());
        }
        let room_id = self.runtime_state.reach_agent_session_id(&reach.agent_id);
        let outcome: Result<RuntimeToolResult, DaemonError> = match canonical_tool {
            ARCHIVED_ROOMS => self
                .archived_rooms_command(&reach, arguments)
                .await
                .map(|payload| RuntimeToolResult { ok: true, payload }),
            FILES => self.parity_files_manage(&reach, arguments).await,
            NOTIFICATIONS => self
                .parity_notifications(&reach, arguments)
                .await
                .map(|payload| RuntimeToolResult { ok: true, payload }),
            MACHINES => self
                .parity_machines_manage(&reach, arguments)
                .await
                .map(|payload| RuntimeToolResult { ok: true, payload }),
            VOICE => self
                .voice_command(&reach, arguments)
                .await
                .map(|payload| RuntimeToolResult { ok: true, payload }),
            SLICES => self
                .slices_command(&reach, arguments)
                .await
                .map(|payload| RuntimeToolResult { ok: true, payload }),
            _ => Err(bad_args(canonical_tool, "unknown service command")),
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
        let command: FilesCommand =
            serde_json::from_value(arguments).map_err(|e| bad_args(FILES, e))?;
        match command {
            FilesCommand::Mkdir { path, machine } => {
                let raw = non_empty(FILES, "path", path)?;
                if !raw.starts_with('/') && !raw.starts_with("~/") {
                    return Err(bad_args(FILES, "path must be absolute or start with ~/"));
                }
                let machine = machine_arg(machine);
                if machine.is_none() {
                    let guard = self.runtime_state.machine_state_guard();
                    let resolved = match raw.strip_prefix("~/") {
                        Some(rest) => std::env::var_os("HOME")
                            .map(std::path::PathBuf::from)
                            .ok_or_else(|| {
                                bad_args(FILES, "HOME is not set; pass an absolute path")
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
                        FILES,
                        machine.as_deref(),
                        LocalDaemonRequest::CreateWorkspaceDirectory(
                            CreateWorkspaceDirectoryRequest { path: raw },
                        ),
                    )
                    .await?;
                Ok(RuntimeToolResult { ok: true, payload })
            }
            FilesCommand::Move {
                source,
                destination_folder,
                name,
                conflict,
                source_machine,
                destination_machine,
                wait_seconds,
            } => {
                self.runtime_state
                    .files_move_for_agent(
                        &reach.agent_id,
                        crate::runtime::state::machine_files_tools::FilesMoveRequest {
                            source_machine: machine_arg(source_machine),
                            source_path: non_empty(FILES, "source", source)?,
                            destination_machine: machine_arg(destination_machine),
                            destination_folder: non_empty(
                                FILES,
                                "destination_folder",
                                destination_folder,
                            )?,
                            name,
                            conflict,
                            wait_seconds,
                        },
                    )
                    .await
            }
            FilesCommand::EmptyTrash(TrashSelection { trash_paths, all }) => {
                let selection = match (trash_paths, all) {
                    (Some(paths), false) => Some(require_non_empty_list(
                        FILES,
                        "trash_paths",
                        Some(paths),
                    )?),
                    (None, true) => None,
                    _ => {
                        return Err(bad_args(
                            FILES,
                            "name the Trash entries in `trash_paths`, or pass `\"all\": true` to empty the whole Trash",
                        ))
                    }
                };
                Ok(self.runtime_state.files_empty_trash_paths(selection).await)
            }
            FilesCommand::SyncCreate {
                path,
                machines,
                name,
                ignore_patterns,
                machine,
            } => {
                if machines.is_empty() {
                    return Err(bad_args(
                        FILES,
                        "`machines` must name at least one peer machine and path",
                    ));
                }
                let request = LocalDaemonRequest::CreateFolderSync(CreateFolderSyncRequest {
                    name,
                    path: non_empty(FILES, "path", path)?,
                    machines,
                    ignore_patterns,
                });
                self.files_sync_request(reach, machine, request).await
            }
            FilesCommand::SyncList { machine } => {
                let request = LocalDaemonRequest::ListFolderSyncs(ListFolderSyncsRequest {});
                self.files_sync_request(reach, machine, request).await
            }
            FilesCommand::SyncStatus(FolderSyncArgs { sync_id, machine }) => {
                let request = LocalDaemonRequest::GetFolderSyncStatus(GetFolderSyncStatusRequest {
                    sync_id: non_empty(FILES, "sync_id", sync_id)?,
                });
                self.files_sync_request(reach, machine, request).await
            }
            FilesCommand::SyncPause(args) => self.files_sync_paused(reach, args, true).await,
            FilesCommand::SyncResume(args) => self.files_sync_paused(reach, args, false).await,
            FilesCommand::SyncRemove(FolderSyncArgs { sync_id, machine }) => {
                let request = LocalDaemonRequest::RemoveFolderSync(RemoveFolderSyncRequest {
                    sync_id: non_empty(FILES, "sync_id", sync_id)?,
                });
                self.files_sync_request(reach, machine, request).await
            }
            FilesCommand::PathInUse { path } => {
                let raw = non_empty(FILES, "path", path)?;
                let report = tokio::task::spawn_blocking(move || {
                    crate::runtime::path_in_use::check_path_in_use(&raw)
                })
                .await
                .map_err(|error| DaemonError::LocalTransport {
                    operation: FILES,
                    message: format!("path_in_use task failed: {error}"),
                })??;
                let payload =
                    serde_json::to_value(report).map_err(|error| DaemonError::LocalTransport {
                        operation: FILES,
                        message: format!("encode path_in_use report: {error}"),
                    })?;
                Ok(RuntimeToolResult { ok: true, payload })
            }
        }
    }

    async fn files_sync_paused(
        &self,
        reach: &ReachCaller,
        FolderSyncArgs { sync_id, machine }: FolderSyncArgs,
        paused: bool,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let request = LocalDaemonRequest::SetFolderSyncPaused(SetFolderSyncPausedRequest {
            sync_id: non_empty(FILES, "sync_id", sync_id)?,
            paused,
        });
        self.files_sync_request(reach, machine, request).await
    }

    /// A folder sync request runs where the person's own request would: here, or on `machine`.
    async fn files_sync_request(
        &self,
        reach: &ReachCaller,
        machine: Option<String>,
        request: LocalDaemonRequest,
    ) -> Result<RuntimeToolResult, DaemonError> {
        let payload = self
            .dispatch_owner_parity_request(reach, FILES, machine_arg(machine).as_deref(), request)
            .await?;
        Ok(RuntimeToolResult { ok: true, payload })
    }

    async fn parity_notifications(
        &self,
        reach: &ReachCaller,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, DaemonError> {
        let command: NotificationsCommand =
            serde_json::from_value(arguments).map_err(|e| bad_args(NOTIFICATIONS, e))?;
        let cards = |card_ids: Vec<String>, change| -> Result<LocalDaemonRequest, DaemonError> {
            Ok(LocalDaemonRequest::SetInboxCardState(
                SetInboxCardStateRequest {
                    card_ids: require_non_empty_list(NOTIFICATIONS, "card_ids", Some(card_ids))?,
                    change,
                },
            ))
        };
        let subscription = |subscription_id: String,
                            change|
         -> Result<LocalDaemonRequest, DaemonError> {
            Ok(LocalDaemonRequest::UpdateNotificationSubscription(
                UpdateNotificationSubscriptionRequest {
                    subscription_id: non_empty(NOTIFICATIONS, "subscription_id", subscription_id)?,
                    change,
                },
            ))
        };
        let named = |machine: &Option<String>| {
            machine
                .as_deref()
                .map(str::trim)
                .filter(|machine| !machine.is_empty())
                .map(str::to_owned)
        };
        // Without a machine, a card is changed on the machine that holds it.
        let anywhere = match &command {
            NotificationsCommand::MarkRead(CardsArgs { card_ids, machine })
                if named(machine).is_none() =>
            {
                Some((card_ids.clone(), InboxCardChange::Read { read: true }))
            }
            NotificationsCommand::MarkUnread(CardsArgs { card_ids, machine })
                if named(machine).is_none() =>
            {
                Some((card_ids.clone(), InboxCardChange::Read { read: false }))
            }
            NotificationsCommand::Dismiss(CardsArgs { card_ids, machine })
                if named(machine).is_none() =>
            {
                Some((card_ids.clone(), InboxCardChange::Dismiss {}))
            }
            NotificationsCommand::Snooze {
                card_ids,
                until_ms,
                machine,
            } if named(machine).is_none() => Some((
                card_ids.clone(),
                InboxCardChange::Snooze {
                    until_ms: *until_ms,
                },
            )),
            _ => None,
        };
        if let Some((card_ids, change)) = anywhere {
            let card_ids = require_non_empty_list(NOTIFICATIONS, "card_ids", Some(card_ids))?;
            return self.inbox_change(reach, card_ids, change).await;
        }
        let (machine, request) = match command {
            NotificationsCommand::ListInbox {
                machine,
                origin,
                app_id,
                section,
                unread,
                snoozed,
            } => {
                let filter = InboxCardFilter {
                    origin,
                    app_id,
                    section,
                    unread,
                    card_ids: Vec::new(),
                    snoozed,
                };
                return self
                    .inbox_list(reach, named(&machine).as_deref(), filter)
                    .await;
            }
            NotificationsCommand::Show(CardsArgs { card_ids, machine }) => {
                let card_id = one_card(card_ids)?;
                return self
                    .inbox_show(reach, named(&machine).as_deref(), &card_id)
                    .await;
            }
            NotificationsCommand::Act {
                card_ids,
                choice,
                reply,
                machine,
            } => {
                let card_id = one_card(card_ids)?;
                let choice = non_empty(NOTIFICATIONS, "choice", choice)?;
                return self
                    .inbox_act(reach, named(&machine).as_deref(), &card_id, &choice, reply)
                    .await;
            }
            NotificationsCommand::ClearGroup { group, machine } => {
                let group = non_empty(NOTIFICATIONS, "group", group)?;
                return self
                    .inbox_clear_group(reach, named(&machine).as_deref(), &group)
                    .await;
            }
            NotificationsCommand::MarkRead(CardsArgs { card_ids, machine }) => (
                machine,
                cards(card_ids, InboxCardChange::Read { read: true })?,
            ),
            NotificationsCommand::MarkUnread(CardsArgs { card_ids, machine }) => (
                machine,
                cards(card_ids, InboxCardChange::Read { read: false })?,
            ),
            NotificationsCommand::Dismiss(CardsArgs { card_ids, machine }) => {
                (machine, cards(card_ids, InboxCardChange::Dismiss {})?)
            }
            NotificationsCommand::Snooze {
                card_ids,
                until_ms,
                machine,
            } => (
                machine,
                cards(card_ids, InboxCardChange::Snooze { until_ms })?,
            ),
            NotificationsCommand::Mute { agent_id } => {
                (None, self.mute_in_callers_room(reach, agent_id, true)?)
            }
            NotificationsCommand::Unmute { agent_id } => {
                (None, self.mute_in_callers_room(reach, agent_id, false)?)
            }
            NotificationsCommand::ListSubscriptions { machine } => (
                machine,
                LocalDaemonRequest::ListNotificationSubscriptions(
                    ListNotificationSubscriptionsRequest,
                ),
            ),
            NotificationsCommand::SetMode {
                subscription_id,
                mode,
                machine,
            } => (
                machine,
                subscription(
                    subscription_id,
                    NotificationSubscriptionChange::Mode { mode },
                )?,
            ),
            NotificationsCommand::Pause(SubscriptionArgs {
                subscription_id,
                machine,
            }) => (
                machine,
                subscription(
                    subscription_id,
                    NotificationSubscriptionChange::Paused { paused: true },
                )?,
            ),
            NotificationsCommand::Resume(SubscriptionArgs {
                subscription_id,
                machine,
            }) => (
                machine,
                subscription(
                    subscription_id,
                    NotificationSubscriptionChange::Paused { paused: false },
                )?,
            ),
            NotificationsCommand::SetSubscriber {
                subscription_id,
                agent_id,
                machine,
            } => (
                machine,
                subscription(
                    subscription_id,
                    NotificationSubscriptionChange::Subscriber {
                        agent_id: non_empty(NOTIFICATIONS, "agent_id", agent_id)?,
                    },
                )?,
            ),
            NotificationsCommand::Test(SubscriptionArgs {
                subscription_id,
                machine,
            }) => (
                machine,
                LocalDaemonRequest::TestNotificationSubscription(
                    TestNotificationSubscriptionRequest {
                        subscription_id: non_empty(
                            NOTIFICATIONS,
                            "subscription_id",
                            subscription_id,
                        )?,
                    },
                ),
            ),
            NotificationsCommand::Trace(SubscriptionArgs {
                subscription_id,
                machine,
            }) => (
                machine,
                LocalDaemonRequest::ReadNotificationTrace(ReadNotificationTraceRequest {
                    subscription_id: non_empty(NOTIFICATIONS, "subscription_id", subscription_id)?,
                }),
            ),
            NotificationsCommand::Remove(SubscriptionArgs {
                subscription_id,
                machine,
            }) => (
                machine,
                LocalDaemonRequest::RemoveNotificationSubscription(
                    RemoveNotificationSubscriptionRequest {
                        subscription_id: non_empty(
                            NOTIFICATIONS,
                            "subscription_id",
                            subscription_id,
                        )?,
                    },
                ),
            ),
        };
        self.dispatch_owner_parity_request(
            reach,
            NOTIFICATIONS,
            machine_arg(machine).as_deref(),
            request,
        )
        .await
    }

    /// Mute is a setting of the caller's own Room: the Room comes from the caller, and the agent
    /// must be one of that Room's (row 1140 review, P2).
    fn mute_in_callers_room(
        &self,
        reach: &ReachCaller,
        agent_id: String,
        muted: bool,
    ) -> Result<LocalDaemonRequest, DaemonError> {
        let agent_id = non_empty(NOTIFICATIONS, "agent_id", agent_id)?;
        let session_id = self
            .runtime_state
            .reach_agent_session_id(&reach.agent_id)
            .ok_or_else(|| bad_args(NOTIFICATIONS, "mute needs the caller's own Room"))?;
        if self
            .runtime_state
            .reach_agent_session_id(&agent_id)
            .as_deref()
            != Some(session_id.as_str())
        {
            return Err(bad_args(
                NOTIFICATIONS,
                format!(
                    "`{agent_id}` is not an agent of your Room; mute works in your own Room only"
                ),
            ));
        }
        Ok(LocalDaemonRequest::SetInboxMute(SetInboxMuteRequest {
            origin: PersonInboxOrigin {
                session_id,
                agent_id,
            },
            muted,
        }))
    }

    async fn parity_machines_manage(
        &self,
        reach: &ReachCaller,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, DaemonError> {
        let command: MachinesCommand =
            serde_json::from_value(arguments).map_err(|e| bad_args(MACHINES, e))?;
        let (machine, request) = match command {
            MachinesCommand::ListProcesses {
                session_id,
                provider,
                machine,
            } => {
                return self
                    .list_machine_processes(reach, machine_arg(machine), session_id, provider)
                    .await
            }
            MachinesCommand::StopProcesses {
                session_id,
                process_id,
                agent_id,
                machine,
            } => {
                let target = match (machine_arg(process_id), machine_arg(agent_id)) {
                    (Some(process_id), None) => ProcessControlTarget::Process { process_id },
                    (None, Some(agent_id)) => ProcessControlTarget::Agent { agent_id },
                    _ => {
                        return Err(bad_args(
                            MACHINES,
                            "provide exactly one of `process_id` or `agent_id`",
                        ))
                    }
                };
                (
                    machine,
                    LocalDaemonRequest::StopSessionProcesses(StopSessionProcessesRequest {
                        session_id: non_empty(MACHINES, "session_id", session_id)?,
                        target,
                    }),
                )
            }
            MachinesCommand::StartProcessNow(ProcessArgs {
                session_id,
                process_id,
                machine,
            }) => (
                machine,
                LocalDaemonRequest::StartSessionProcessNow(StartSessionProcessNowRequest {
                    session_id: non_empty(MACHINES, "session_id", session_id)?,
                    process_id: non_empty(MACHINES, "process_id", process_id)?,
                }),
            ),
            MachinesCommand::RunProcessRemotely {
                session_id,
                process_id,
                destination_machine,
                machine,
            } => (
                machine,
                LocalDaemonRequest::RunSessionProcessRemotely(RunSessionProcessRemotelyRequest {
                    session_id: non_empty(MACHINES, "session_id", session_id)?,
                    process_id: non_empty(MACHINES, "process_id", process_id)?,
                    kernel: machine_arg(destination_machine),
                }),
            ),
            MachinesCommand::TeardownProviders {
                provider,
                force,
                machine,
            } => (
                machine,
                LocalDaemonRequest::TeardownProviderProcesses(TeardownProviderProcessesRequest {
                    provider,
                    force,
                }),
            ),
            MachinesCommand::CopyContext {
                ticket,
                owner_managed,
                launch_id,
                machine,
            } => {
                if ticket.is_some() == owner_managed.is_some() {
                    return Err(bad_args(
                        MACHINES,
                        "provide exactly one of `ticket` or `owner_managed`",
                    ));
                }
                // `owner_managed` transfers require `interactive: true` so the kernel runs its
                // native owner confirmation and Vault unlock gate; `ticket` transfers stay
                // non-interactive and preserve Vault-locked refusals.
                let interactive = owner_managed.is_some();
                (
                    machine,
                    LocalDaemonRequest::StartManagedContextTransfer(Box::new(
                        StartManagedContextTransferRequest {
                            ticket: ticket.map(|t| *t),
                            owner_managed: owner_managed.map(|o| *o),
                            interactive,
                            launch_id,
                        },
                    )),
                )
            }
            MachinesCommand::CopyContextStatus {
                context_id,
                machine,
            } => (
                machine,
                LocalDaemonRequest::GetManagedContextTransferStatus(
                    GetManagedContextTransferStatusRequest {
                        context_id: non_empty(MACHINES, "context_id", context_id)?,
                    },
                ),
            ),
            MachinesCommand::CopyContextTarget {
                context_id,
                plan_digest,
                machine,
            } => (
                machine,
                LocalDaemonRequest::GetManagedContextLaunchTarget(
                    GetManagedContextLaunchTargetRequest {
                        context_id: non_empty(MACHINES, "context_id", context_id)?,
                        plan_digest: non_empty(MACHINES, "plan_digest", plan_digest)?,
                    },
                ),
            ),
            MachinesCommand::ListRemote { machine } => (
                machine,
                LocalDaemonRequest::ListRemoteMachines(ListRemoteMachinesRequest),
            ),
            MachinesCommand::Forget {
                machine_ref,
                machine,
            } => (
                machine,
                LocalDaemonRequest::ForgetRemoteMachine(ForgetRemoteMachineRequest {
                    machine_ref: non_empty(MACHINES, "machine_ref", machine_ref)?,
                }),
            ),
            // Undo restores only a machine forgotten on the target kernel, named without
            // ambiguity; approving a machine that was never forgotten stays the person's own
            // Approve (row 1141 review, P2).
            MachinesCommand::UndoForget {
                machine_ref,
                machine,
            } => (
                machine,
                LocalDaemonRequest::ApproveRemoteMachine(ApproveRemoteMachineRequest {
                    machine_ref: non_empty(MACHINES, "machine_ref", machine_ref)?,
                    forgotten_only: true,
                }),
            ),
            MachinesCommand::ForgetGateway { name, machine } => (
                machine,
                LocalDaemonRequest::ForgetGatewayKernel(ForgetGatewayKernelRequest {
                    name: non_empty(MACHINES, "name", name)?,
                }),
            ),
            MachinesCommand::Identity => {
                let config = self.config_projection.snapshot();
                let started_at_ms = self.kernel_started_at_ms;
                let machine_alias = config.machine_name();
                let daemon_id = config.daemon_id;
                let machine_id = config.host_machine_id;
                let identity = tokio::task::spawn_blocking(move || {
                    crate::runtime::kernel_process_identity::collect_runtime_identity(
                        daemon_id,
                        machine_id,
                        machine_alias,
                        started_at_ms,
                    )
                })
                .await
                .map_err(|error| DaemonError::LocalTransport {
                    operation: MACHINES,
                    message: format!("machines identity task failed: {error}"),
                })?;
                return serde_json::to_value(identity).map_err(|error| {
                    DaemonError::LocalTransport {
                        operation: MACHINES,
                        message: format!("encode kernel identity: {error}"),
                    }
                });
            }
        };
        self.dispatch_owner_parity_request(
            reach,
            MACHINES,
            machine_arg(machine).as_deref(),
            request,
        )
        .await
    }

    /// The machine's telemetry and provider processes, and each Room's resources. One named Room
    /// fails the listing when it cannot be read; a listing of every Room names those it could not
    /// read (row 1141 review, P2).
    async fn list_machine_processes(
        &self,
        reach: &ReachCaller,
        machine: Option<String>,
        session_id: Option<String>,
        provider: Option<String>,
    ) -> Result<serde_json::Value, DaemonError> {
        let machine = machine.as_deref();
        let telemetry = match self
            .dispatch_owner_parity_request(
                reach,
                MACHINES,
                machine,
                LocalDaemonRequest::GetKernelResourceTelemetry(GetKernelResourceTelemetryRequest),
            )
            .await
        {
            Ok(value) => value,
            Err(error) => serde_json::json!({ "unavailable": error.to_string() }),
        };
        let provider_processes = self
            .dispatch_owner_parity_request(
                reach,
                MACHINES,
                machine,
                LocalDaemonRequest::ListProviderProcesses(ListProviderProcessesRequest {
                    provider,
                }),
            )
            .await?;
        let room_resources = |session_id: String| {
            self.dispatch_owner_parity_request(
                reach,
                MACHINES,
                machine,
                LocalDaemonRequest::GetMachineRoomResources(GetMachineRoomResourcesRequest {
                    session_id,
                }),
            )
        };
        let mut rooms = Vec::new();
        let mut room_failures = Vec::new();
        if let Some(session_id) = machine_arg(session_id) {
            let resources = room_resources(session_id.clone()).await?;
            rooms.push(serde_json::json!({ "session_id": session_id, "resources": resources }));
        } else {
            let listed = self
                .dispatch_owner_parity_request(
                    reach,
                    MACHINES,
                    machine,
                    LocalDaemonRequest::ListSessions(ListSessionsRequest),
                )
                .await?;
            let session_ids: Vec<String> = listed
                .pointer("/SessionsListed/sessions")
                .and_then(serde_json::Value::as_array)
                .map(|sessions| {
                    sessions
                        .iter()
                        .filter_map(|s| s.get("id").and_then(serde_json::Value::as_str))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            for session_id in session_ids {
                match room_resources(session_id.clone()).await {
                    Ok(resources) => rooms.push(
                        serde_json::json!({ "session_id": session_id, "resources": resources }),
                    ),
                    Err(error) => room_failures.push(serde_json::json!({
                        "session_id": session_id,
                        "error": crate::error::runtime_tool::message(&error),
                    })),
                }
            }
        }
        Ok(serde_json::json!({
            "telemetry": telemetry,
            "provider_processes": provider_processes,
            "rooms": rooms,
            "room_failures": room_failures,
        }))
    }
}
