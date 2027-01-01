// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Caller-scoped App worker control and automation configuration.
//! Room collaborators configure only targets they control, under the Room's App owner.
use super::{
    app_automation_owned_state::ConfigureAppAutomation, app_oauth_presentation::SignInAsker,
    KernelRuntimeState,
};
use crate::{
    durable_state::app_worker_lifecycle::{StartGate, WorkerPhase, WorkerStatus},
    local::{
        AppAutomationStatus, AppAutomationSummary, AppRequestErrorCode, AppWorkerAction,
        AppWorkerPhase, AppWorkerSummary, LocalDaemonRequest, LocalDaemonResponse,
    },
    runtime::{app_operation_budget::AppOperationBudget, command::KernelCommand},
};
use chariox_app_runtime::app_outbox::{AutomationConfiguration, AutomationStatus};

impl KernelRuntimeState {
    /// MD-4: choose the App lane before allocating its unrelated operation futures.
    pub fn execute_app_control_request<'a>(
        &'a self,
        command: &'a KernelCommand,
        request: &'a LocalDaemonRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<LocalDaemonResponse>> + Send + 'a>>
    {
        match request {
            LocalDaemonRequest::ListAppInstallations(_)
            | LocalDaemonRequest::AcceptAppHostAction(_)
            | LocalDaemonRequest::RestoreAppDataSnapshot(_)
            | LocalDaemonRequest::GrantAppFile(_)
            | LocalDaemonRequest::PreviewDeploymentApps(_)
            | LocalDaemonRequest::PrepareDeploymentApps(_)
            | LocalDaemonRequest::GetAppSet(_)
            | LocalDaemonRequest::SaveAppFileExport(_)
            | LocalDaemonRequest::GetAppWorker(_)
            | LocalDaemonRequest::ControlAppWorker(_)
            | LocalDaemonRequest::ListAppAutomations(_)
            | LocalDaemonRequest::ConfigureAppAutomation(_)
            | LocalDaemonRequest::DisableAppAutomation(_)
            | LocalDaemonRequest::UninstallApp(_)
            | LocalDaemonRequest::GetAppLogs(_)
            | LocalDaemonRequest::CreateAppInboxRoute(_)
            | LocalDaemonRequest::RemoveAppInboxRoute(_)
            | LocalDaemonRequest::SetAppInboxRoutePaused(_)
            | LocalDaemonRequest::PauseAppAutomation(_)
            | LocalDaemonRequest::ListAppInboxRoutes(_)
            | LocalDaemonRequest::TestAppInboxRoute(_)
            | LocalDaemonRequest::GrantAppConnection(_)
            | LocalDaemonRequest::RevokeAppConnection(_)
            | LocalDaemonRequest::ListAppConnections(_)
            | LocalDaemonRequest::GrantAppAccount(_)
            | LocalDaemonRequest::RevokeAppAccount(_)
            | LocalDaemonRequest::ListAppAccounts(_)
            | LocalDaemonRequest::StartAppOAuth(_)
            | LocalDaemonRequest::GetAppOAuthStatus(_)
            | LocalDaemonRequest::CancelAppOAuth(_)
            | LocalDaemonRequest::ListAppAgentRules(_)
            | LocalDaemonRequest::SetAppAgentRule(_)
            | LocalDaemonRequest::ListAppAgentPermissions(_)
            | LocalDaemonRequest::RevokeAppAgentPermission(_)
            | LocalDaemonRequest::SetAppAgentPermission(_)
            | LocalDaemonRequest::InspectAppConfirmationInput(_)
            | LocalDaemonRequest::RevokeAppFileGrants(_)
            | LocalDaemonRequest::OpenAppExternalFiles(_)
            | LocalDaemonRequest::ListAppFolderGrants(_)
            | LocalDaemonRequest::GrantAppFolder(_)
            | LocalDaemonRequest::DeclineAppFolderRequest(_)
            | LocalDaemonRequest::RevokeAppFolderGrant(_) => {
                Box::pin(self.execute_app_control_request_selected(command, request))
            }
            _ => Box::pin(async { None }),
        }
    }

    async fn execute_app_control_request_selected(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Option<LocalDaemonResponse> {
        if let LocalDaemonRequest::ListAppInstallations(list) = request {
            let room_id = list.session_id.as_deref()?;
            let caller = match crate::runtime::app_control::owner(command) {
                Ok(owner) => owner,
                Err(code) => return Some(failed(code)),
            };
            let room = match self.owned.session_store.get_session(room_id) {
                Ok(room)
                    if self.is_room_member(&room, &caller)
                        && room.status() != crate::session::SessionStatus::Ended =>
                {
                    room
                }
                _ => return Some(failed(AppRequestErrorCode::Unauthorized)),
            };
            let room_caller = self.room_member_user_id_in(room.owner_user_id(), &caller);
            if room.owner_user_id() == room_caller && self.room_provider_origin.is_none() {
                // The owner can list every installation on this kernel.
                return None;
            }
            return Some(
                match self.list_room_notification_apps(list, &room_caller).await {
                    Ok(response) => response,
                    Err(code) => failed(code),
                },
            );
        }
        if let LocalDaemonRequest::AcceptAppHostAction(request) = request {
            use crate::runtime::command::{KernelCallerKind, KernelCommandSource};
            if !matches!(
                command.source,
                KernelCommandSource::LocalCli
                    | KernelCommandSource::LocalIpc
                    | KernelCommandSource::RelayClient
            ) || !matches!(
                command.caller.caller_kind,
                KernelCallerKind::LocalClient | KernelCallerKind::RemoteClient
            ) {
                return Some(failed(AppRequestErrorCode::Unauthorized));
            }
            return Some(match crate::runtime::app_control::owner(command) {
                Ok(owner) => Box::pin(self.accept_app_host_action(owner, request.clone())).await,
                Err(code) => failed(code),
            });
        }
        if let LocalDaemonRequest::RestoreAppDataSnapshot(request) = request {
            let owner = match crate::runtime::app_control::owner(command) {
                Ok(owner) => owner,
                Err(code) => return Some(failed(code)),
            };
            let lifecycle = self.app_control().lifecycle().clone();
            let request = request.clone();
            let response = LocalDaemonResponse::AppDataSnapshotRestored {
                installation_id: request.installation_id.clone(),
                generation: request.expected_generation.clone(),
                snapshot_id: request.snapshot_id.clone(),
            };
            return Some(
                match tokio::task::spawn_blocking(move || {
                    lifecycle.restore_snapshot_blocking(&owner, &request)
                })
                .await
                {
                    Ok(Ok(())) => response,
                    Ok(Err(code)) => failed(code),
                    Err(_) => failed(AppRequestErrorCode::StorageUnavailable),
                },
            );
        }
        if let LocalDaemonRequest::GrantAppFile(request) = request {
            return Some(match crate::runtime::app_control::owner(command) {
                Ok(owner) => Box::pin(self.grant_app_file(owner, request.clone())).await,
                Err(code) => failed(code),
            });
        }
        if let LocalDaemonRequest::PreviewDeploymentApps(request) = request {
            return Some(Box::pin(self.preview_deployment_apps(command, request)).await);
        }
        if let LocalDaemonRequest::PrepareDeploymentApps(request) = request {
            return Some(Box::pin(self.prepare_deployment_apps(command, request)).await);
        }
        if let LocalDaemonRequest::GetAppSet(_) = request {
            // Boxed: the App set is read through this same dispatch.
            return Some(Box::pin(self.app_set(command)).await);
        }
        if let LocalDaemonRequest::SaveAppFileExport(request) = request {
            return Some(match crate::runtime::app_control::owner(command) {
                Ok(owner) => Box::pin(self.save_app_file_export(owner, request.clone())).await,
                Err(code) => failed(code),
            });
        }
        if let LocalDaemonRequest::InspectAppConfirmationInput(request) = request {
            let caller = match crate::runtime::app_control::owner(command) {
                Ok(owner) => owner,
                Err(code) => return Some(failed(code)),
            };
            let Some(stored) = self
                .app_control()
                .confirmation_inputs()
                .get(&request.interaction_id)
            else {
                return Some(failed(AppRequestErrorCode::NotFound));
            };
            let authorized = self
                .owned
                .session_store
                .get_session(&stored.session_id)
                .map_or_else(
                    |_| caller == stored.owner,
                    |session| {
                        self.owned.acts_for_owner_in(
                            session.owner_user_id(),
                            &caller,
                            &stored.owner,
                        )
                    },
                );
            if !authorized {
                return Some(failed(AppRequestErrorCode::Unauthorized));
            }
            let page = crate::runtime::app_tcp::fence::AppConfirmationInputStore::read_page(
                stored.bytes.as_str(),
                request.offset,
                request.limit,
            );
            return Some(LocalDaemonResponse::AppConfirmationInputChunk {
                interaction_id: request.interaction_id.clone(),
                offset: page.offset,
                total_bytes: page.total_bytes,
                chunk: page.chunk,
                next_offset: page.next_offset,
            });
        }
        if let LocalDaemonRequest::StartAppOAuth(request) = request {
            let owner = match crate::runtime::app_control::owner(command) {
                Ok(owner) => owner,
                Err(code) => return Some(failed(code)),
            };
            let origin_client = crate::runtime::ui_surface::person_client(&command.caller);
            let asker = match self.asking_agent(&command.caller) {
                Some(agent) => SignInAsker::Agent(agent),
                None => SignInAsker::Person,
            };
            return Some(
                Box::pin(self.start_app_oauth_flow(owner, origin_client, asker, request)).await,
            );
        }
        if let LocalDaemonRequest::GetAppOAuthStatus(request) = request {
            let owner = match crate::runtime::app_control::owner(command) {
                Ok(owner) => owner,
                Err(code) => return Some(failed(code)),
            };
            let Some(snap) = self
                .app_control()
                .oauth_flows()
                .get_flow(&owner, &request.flow_id)
            else {
                return Some(failed(AppRequestErrorCode::NotFound));
            };
            return Some(LocalDaemonResponse::AppOAuthFlow(map_oauth_flow_summary(
                snap,
            )));
        }
        if let LocalDaemonRequest::CancelAppOAuth(request) = request {
            let owner = match crate::runtime::app_control::owner(command) {
                Ok(owner) => owner,
                Err(code) => return Some(failed(code)),
            };
            let Some(snap) = self
                .app_control()
                .oauth_flows()
                .cancel_flow(&owner, &request.flow_id)
            else {
                return Some(failed(AppRequestErrorCode::NotFound));
            };
            return Some(LocalDaemonResponse::AppOAuthFlow(map_oauth_flow_summary(
                snap,
            )));
        }
        let installation = match request {
            LocalDaemonRequest::GetAppWorker(request) => &request.installation_id,
            LocalDaemonRequest::ControlAppWorker(request) => &request.installation_id,
            LocalDaemonRequest::ListAppAutomations(request) => &request.installation_id,
            LocalDaemonRequest::ConfigureAppAutomation(request) => &request.installation_id,
            LocalDaemonRequest::DisableAppAutomation(request) => &request.installation_id,
            LocalDaemonRequest::PauseAppAutomation(request) => &request.installation_id,
            LocalDaemonRequest::UninstallApp(request) => &request.installation_id,
            LocalDaemonRequest::GetAppLogs(request) => &request.installation_id,
            LocalDaemonRequest::CreateAppInboxRoute(request) => &request.installation_id,
            LocalDaemonRequest::RemoveAppInboxRoute(request) => &request.installation_id,
            LocalDaemonRequest::SetAppInboxRoutePaused(request) => &request.installation_id,
            LocalDaemonRequest::ListAppInboxRoutes(request) => &request.installation_id,
            LocalDaemonRequest::TestAppInboxRoute(request) => &request.installation_id,
            LocalDaemonRequest::GrantAppConnection(request) => &request.installation_id,
            LocalDaemonRequest::RevokeAppConnection(request) => &request.installation_id,
            LocalDaemonRequest::ListAppConnections(request) => &request.installation_id,
            LocalDaemonRequest::GrantAppAccount(request) => &request.installation_id,
            LocalDaemonRequest::RevokeAppAccount(request) => &request.installation_id,
            LocalDaemonRequest::ListAppAccounts(request) => &request.installation_id,
            LocalDaemonRequest::ListAppAgentRules(request) => &request.installation_id,
            LocalDaemonRequest::SetAppAgentRule(request) => &request.installation_id,
            LocalDaemonRequest::ListAppAgentPermissions(request) => &request.installation_id,
            LocalDaemonRequest::RevokeAppAgentPermission(request) => &request.installation_id,
            LocalDaemonRequest::SetAppAgentPermission(request) => &request.installation_id,
            LocalDaemonRequest::RevokeAppFileGrants(request) => &request.installation_id,
            LocalDaemonRequest::OpenAppExternalFiles(request) => &request.installation_id,
            LocalDaemonRequest::ListAppFolderGrants(request) => &request.installation_id,
            LocalDaemonRequest::GrantAppFolder(request) => &request.installation_id,
            LocalDaemonRequest::DeclineAppFolderRequest(request) => &request.installation_id,
            LocalDaemonRequest::RevokeAppFolderGrant(request) => &request.installation_id,
            _ => return None,
        };
        let caller = match crate::runtime::app_control::owner(command) {
            Ok(owner) => owner,
            Err(code) => return Some(failed(code)),
        };
        let scoped_room = match request {
            LocalDaemonRequest::ListAppAutomations(request) => request.session_id.as_deref(),
            LocalDaemonRequest::DisableAppAutomation(request) => request.session_id.as_deref(),
            LocalDaemonRequest::PauseAppAutomation(request) => request.session_id.as_deref(),
            _ => None,
        };
        if let Some(room_id) = scoped_room {
            let Ok(room) = self.owned.session_store.get_session(room_id) else {
                return Some(failed(AppRequestErrorCode::Unauthorized));
            };
            let room_caller = self.room_member_user_id_in(room.owner_user_id(), &caller);
            if !room.has_member(&room_caller)
                || room.status() == crate::session::SessionStatus::Ended
                || ((room_caller != room.owner_user_id() || self.room_provider_origin.is_some())
                    && !self.room_notification_apps(room_id).contains(installation))
            {
                return Some(failed(AppRequestErrorCode::Unauthorized));
            }
            return Some(
                self.scoped_app_automation_response(
                    &room_caller,
                    room.owner_user_id(),
                    room_id,
                    installation,
                    request,
                )
                .await
                .unwrap_or_else(failed),
            );
        }
        let (owner, caller) = if let LocalDaemonRequest::ConfigureAppAutomation(configure) = request
        {
            let Ok(room) = self.owned.session_store.get_session(&configure.session_id) else {
                return Some(failed(AppRequestErrorCode::NotFound));
            };
            let room_caller = self.room_member_user_id_in(room.owner_user_id(), &caller);
            if !room.has_member(&room_caller)
                || room.status() == crate::session::SessionStatus::Ended
            {
                return Some(failed(AppRequestErrorCode::Unauthorized));
            }
            if (room.owner_user_id() != room_caller || self.room_provider_origin.is_some())
                && !self
                    .room_notification_apps(room.id())
                    .contains(installation)
            {
                return Some(failed(AppRequestErrorCode::Unauthorized));
            }
            (room.owner_user_id().to_owned(), room_caller)
        } else {
            (caller.clone(), caller)
        };
        if installation.is_empty()
            || installation.len() > 128
            || installation.chars().any(char::is_control)
        {
            return Some(failed(AppRequestErrorCode::InvalidRequest));
        }
        let installation = installation.clone();
        if matches!(
            request,
            LocalDaemonRequest::ControlAppWorker(_) | LocalDaemonRequest::UninstallApp(_)
        ) {
            if let Err(code) = self
                .app_control()
                .require_owned_installation(&owner, &installation, &command.command_id)
                .await
            {
                return Some(failed(code));
            }
            let state = self.clone();
            let input = request.clone();
            let execute_owner = owner.clone();
            return Some(
                self.app_control()
                    .execute_once(&owner, command, request, move || async move {
                        Box::pin(state.app_control_response(
                            execute_owner,
                            caller,
                            installation,
                            input,
                        ))
                        .await
                        .unwrap_or_else(failed)
                    })
                    .await,
            );
        }
        if matches!(
            request,
            LocalDaemonRequest::ListAppAgentRules(_) | LocalDaemonRequest::SetAppAgentRule(_)
        ) {
            use super::app_agent_rules_runtime::RuleSetter;
            let setter = if !super::device_runtime::is_agent_caller(command) {
                RuleSetter::Person
            } else if self.acts_in_the_owners_place(command) {
                RuleSetter::AgentForTheOwner
            } else if !self.owner_consent(command).carries_owners_consent() {
                RuleSetter::Guest
            } else {
                RuleSetter::AnotherAgent
            };
            return Some(
                self.app_agent_rule_request(owner, installation, setter, request.clone())
                    .await
                    .unwrap_or_else(failed),
            );
        }
        Some(
            Box::pin(self.app_control_response(owner, caller, installation, request.clone()))
                .await
                .unwrap_or_else(failed),
        )
    }

    pub async fn app_control_response(
        &self,
        owner: String,
        caller: String,
        installation: String,
        request: LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        let store = self.owned.durable_state_store.clone();
        let (check_owner, check_installation) = (owner.clone(), installation.clone());
        let permit = self.app_control().try_admit()?;
        let current = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store.get_app_installation(&check_owner, &check_installation)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
        .map_err(crate::runtime::app_control::registry_error)?;
        match request {
            LocalDaemonRequest::GetAppWorker(_) => {}
            LocalDaemonRequest::ControlAppWorker(request) => {
                let started = self
                    .control_app_worker(&owner, &installation, request.action)
                    .await?;
                if started {
                    // The durable claim runs on the owner thread after this
                    // returns; report the accepted start, not the stale row.
                    return Ok(LocalDaemonResponse::AppWorker {
                        worker: AppWorkerSummary {
                            installation_id: installation,
                            phase: AppWorkerPhase::Starting,
                            enabled: true,
                            failure: None,
                            updated_at_ms: Some(crate::session::unix_epoch_ms()),
                        },
                    });
                }
            }
            LocalDaemonRequest::ListAppAutomations(_) => {
                let catalog = self.app_catalog(&owner, &installation).await?;
                let owned = self.owned.clone();
                let permit = self.app_control().try_admit()?;
                let automations = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    owned.list_app_automations(&owner, catalog, budget())
                })
                .await
                .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
                .map_err(automation_error)?;
                return Ok(LocalDaemonResponse::AppAutomations {
                    installation_id: installation,
                    automations: automations.iter().map(summary).collect(),
                });
            }
            LocalDaemonRequest::ConfigureAppAutomation(request) => {
                let catalog = self.app_catalog(&owner, &installation).await?;
                let owned = self.owned.clone();
                let permit = self.app_control().try_admit()?;
                let configured = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    owned.configure_app_automation(
                        &owner,
                        catalog,
                        ConfigureAppAutomation {
                            caller_user_id: caller,
                            automation_id: request.automation_id,
                            expected_revision: request.expected_revision,
                            event_name: request.event_name,
                            session_id: request.session_id,
                            publication_ref: request.publication_ref,
                            queue_ref: request.queue_ref,
                            scheduled: request.scheduled,
                        },
                        budget(),
                    )
                })
                .await
                .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
                .map_err(automation_error)?;
                return Ok(LocalDaemonResponse::AppAutomation {
                    installation_id: installation,
                    automation: summary(&configured),
                });
            }
            LocalDaemonRequest::DisableAppAutomation(request) => {
                let catalog = self.app_catalog(&owner, &installation).await?;
                let owned = self.owned.clone();
                let permit = self.app_control().try_admit()?;
                let disabled = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    owned.deactivate_app_automation(
                        &owner,
                        catalog,
                        request.automation_id,
                        request.expected_revision,
                        AutomationStatus::Disabled,
                        budget(),
                    )
                })
                .await
                .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
                .map_err(automation_error)?;
                return Ok(LocalDaemonResponse::AppAutomation {
                    installation_id: installation,
                    automation: summary(&disabled),
                });
            }
            LocalDaemonRequest::PauseAppAutomation(request) => {
                let catalog = self.app_catalog(&owner, &installation).await?;
                let owned = self.owned.clone();
                let permit = self.app_control().try_admit()?;
                let paused = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    owned.deactivate_app_automation(
                        &owner,
                        catalog,
                        request.automation_id,
                        request.expected_revision,
                        AutomationStatus::Paused,
                        budget(),
                    )
                })
                .await
                .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
                .map_err(automation_error)?;
                return Ok(LocalDaemonResponse::AppAutomation {
                    installation_id: installation,
                    automation: summary(&paused),
                });
            }
            LocalDaemonRequest::GetAppLogs(request) => {
                let after = match request.after_sequence.as_deref() {
                    Some(value) => value
                        .parse::<u64>()
                        .map_err(|_| AppRequestErrorCode::InvalidRequest)?,
                    None => 0,
                };
                let limit = usize::from(request.limit.unwrap_or(100));
                let store = self.owned.durable_state_store.clone();
                let (log_owner, log_installation) = (owner.clone(), installation.clone());
                let permit = self.app_control().try_admit()?;
                let entries = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    store.app_logs(&log_owner, &log_installation, after, limit)
                })
                .await
                .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
                .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
                return Ok(LocalDaemonResponse::AppLogs {
                    installation_id: installation,
                    entries: entries
                        .into_iter()
                        .map(|entry| crate::local::AppLogEntrySummary {
                            sequence: entry.sequence.to_string(),
                            at_ms: entry.at_ms,
                            level: entry.level,
                            message: entry.message,
                            fields: entry.fields,
                        })
                        .collect(),
                });
            }
            request @ (LocalDaemonRequest::CreateAppInboxRoute(_)
            | LocalDaemonRequest::RemoveAppInboxRoute(_)
            | LocalDaemonRequest::SetAppInboxRoutePaused(_)
            | LocalDaemonRequest::ListAppInboxRoutes(_)
            | LocalDaemonRequest::TestAppInboxRoute(_)) => {
                return self.app_inbox_request(owner, installation, request).await;
            }
            request @ (LocalDaemonRequest::GrantAppConnection(_)
            | LocalDaemonRequest::RevokeAppConnection(_)
            | LocalDaemonRequest::ListAppConnections(_)) => {
                return self
                    .app_connection_request(owner, installation, request)
                    .await;
            }
            LocalDaemonRequest::RevokeAppFileGrants(request) => {
                return self
                    .revoke_app_file_grants(owner, installation, request)
                    .await;
            }
            LocalDaemonRequest::OpenAppExternalFiles(request) => {
                let active = current.active.is_some();
                let visible = current.visible_in_room(request.session_id.as_deref());
                return self
                    .open_app_external_files(
                        owner,
                        installation,
                        current.generation,
                        active,
                        visible,
                        request,
                    )
                    .await;
            }
            LocalDaemonRequest::ListAppFolderGrants(_) => {
                return self.list_app_folder_grants(owner, installation).await;
            }
            LocalDaemonRequest::GrantAppFolder(request) => {
                let active = current.active.is_some();
                return self
                    .grant_app_folder(owner, installation, active, request)
                    .await;
            }
            LocalDaemonRequest::DeclineAppFolderRequest(request) => {
                return self
                    .decline_app_folder_request(owner, installation, request)
                    .await;
            }
            LocalDaemonRequest::RevokeAppFolderGrant(request) => {
                return self
                    .revoke_app_folder_grant(owner, installation, request)
                    .await;
            }
            request @ (LocalDaemonRequest::GrantAppAccount(_)
            | LocalDaemonRequest::RevokeAppAccount(_)
            | LocalDaemonRequest::ListAppAccounts(_)) => {
                return self.app_account_request(owner, installation, request).await;
            }
            request @ (LocalDaemonRequest::ListAppAgentPermissions(_)
            | LocalDaemonRequest::RevokeAppAgentPermission(_)
            | LocalDaemonRequest::SetAppAgentPermission(_)) => {
                return self
                    .app_agent_permission_request(owner, installation, request)
                    .await;
            }
            LocalDaemonRequest::UninstallApp(request) => {
                return self
                    .uninstall_app(
                        owner,
                        installation,
                        &current.app_id,
                        current.generation,
                        &request.expected_generation,
                        request.delete_data,
                    )
                    .await;
            }
            _ => return Err(AppRequestErrorCode::InvalidRequest),
        }
        self.app_worker_summary(owner, installation).await
    }

    /// The generation is checked before any side effect, so a stale request
    /// changes nothing. Then a user stop (which also withdraws the dormant
    /// catalog, so agents stop seeing its tools) runs before deactivation, so
    /// no App code runs once the installation is inactive. An update committed
    /// between that stop and the deactivation makes the final fence fail with
    /// `Conflict` and leaves the App stopped until an explicit start.
    async fn uninstall_app(
        &self,
        owner: String,
        installation: String,
        app_id: &str,
        current_generation: u64,
        expected_generation: &str,
        delete_data: bool,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        if crate::runtime::builtin_apps::is_system_app_id(app_id) {
            return Err(AppRequestErrorCode::Unauthorized);
        }
        let expected: u64 = expected_generation
            .parse()
            .map_err(|_| AppRequestErrorCode::InvalidRequest)?;
        if expected != current_generation {
            return Err(AppRequestErrorCode::Conflict);
        }
        let lifecycle = self.app_control().lifecycle().clone();
        let (stop_owner, stop_installation) = (owner.clone(), installation.clone());
        let _operation = tokio::task::spawn_blocking(move || {
            lifecycle.begin_uninstall_blocking(
                &stop_owner,
                &stop_installation,
                expected,
                delete_data,
            )
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)??;
        let store = self.owned.durable_state_store.clone();
        let permit = self.app_control().try_admit()?;
        let (view_owner, view_installation) = (owner.clone(), installation.clone());
        let outcome = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store.mutate_app_installation(
                &owner,
                crate::durable_state::apps::AppRegistryMutation::Uninstall {
                    installation_id: installation,
                    expected_generation: expected,
                    now_ms: crate::session::unix_epoch_ms(),
                },
            )
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
        .map_err(|error| match error {
            crate::durable_state::apps::AppRegistryError::Registry(
                chariox_app_runtime::installation::InstallationError::Conflict,
            ) => AppRequestErrorCode::Conflict,
            error => crate::runtime::app_control::registry_error(error),
        })?;
        self.refresh_uninstalled_app_bindings(&view_owner, &view_installation)
            .await;
        self.stop_app_sound(&view_owner, &view_installation).await;
        {
            let folder_grants = self.app_control().folder_grants().clone();
            let fg_owner = view_owner.clone();
            let fg_inst = view_installation.clone();
            let declined_operation_ids = tokio::task::spawn_blocking(move || {
                folder_grants.revoke_for_installation(
                    &fg_owner,
                    &fg_inst,
                    crate::session::unix_epoch_ms(),
                )
            })
            .await
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)??;
            self.close_folder_request_prompts(&declined_operation_ids)
                .await;
        }
        self.remove_app_scheduled_events_for_uninstall(&view_owner, &view_installation)
            .await;
        let crate::durable_state::apps::AppRegistryOutcome::Installation(mut installation) =
            outcome
        else {
            return Err(AppRequestErrorCode::StorageUnavailable);
        };
        // A failure here leaves the App uninstalled with its data; uninstalling
        // again with delete_data finishes the deletion.
        if delete_data {
            self.delete_app_storage(&view_owner, &view_installation)
                .await?;
            let store = self.owned.durable_state_store.clone();
            let permit = self.app_control().try_admit()?;
            let generation = installation.generation;
            installation = tokio::task::spawn_blocking(move || {
                let _permit = permit;
                store.mutate_app_installation(
                    &view_owner,
                    crate::durable_state::apps::AppRegistryMutation::ForgetData {
                        installation_id: view_installation,
                        expected_generation: generation,
                    },
                )
            })
            .await
            .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
            .map_err(crate::runtime::app_control::registry_error)
            .and_then(|outcome| match outcome {
                crate::durable_state::apps::AppRegistryOutcome::Installation(value) => Ok(value),
                _ => Err(AppRequestErrorCode::StorageUnavailable),
            })?;
        }
        let cleanup_store = self.owned.durable_state_store.clone();
        let (cleanup_owner, cleanup_installation, cleanup_generation) = (
            installation.owner_id.clone(),
            installation.installation_id.clone(),
            installation.generation,
        );
        tokio::task::spawn_blocking(move || {
            crate::runtime::app_snapshot_restore::retire_uninstalled(
                &cleanup_store,
                &cleanup_owner,
                &cleanup_installation,
                cleanup_generation,
            )
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)??;
        Ok(LocalDaemonResponse::AppInstallation {
            installation: crate::runtime::app_control::installation_summary(installation),
        })
    }

    /// Deletes the stopped App's storage. A test kernel given fixture storage
    /// deletes from it instead (`AppControlService::fixture_app_storage`).
    async fn delete_app_storage(
        &self,
        // The data directory follows the installation alone; only the test
        // fixture records the owner.
        #[cfg_attr(not(test), allow(unused_variables))] owner: &str,
        installation: &str,
    ) -> Result<(), AppRequestErrorCode> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(storage) = self.app_control().fixture_storage() {
            storage.delete(owner, installation);
            return Ok(());
        }
        let database = self.owned.durable_state_store.path().to_owned();
        let erase_installation = installation.to_owned();
        tokio::task::spawn_blocking(move || {
            use chariox_app_runtime::worker_process::{wasm::storage, WorkerError};
            storage::delete(&database, &erase_installation).map_err(|error| match error {
                WorkerError::Storage("app_storage_busy") => AppRequestErrorCode::Busy,
                _ => AppRequestErrorCode::StorageUnavailable,
            })
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)??;
        Ok(())
    }

    /// Returns whether a new start was accepted (an owner thread was spawned).
    /// A start that finds every live worker slot taken stops the
    /// least-recently-used idle worker (it stays dormant and restarts on use)
    /// and tries once more, as an on-demand start does.
    async fn control_app_worker(
        &self,
        owner: &str,
        installation: &str,
        action: AppWorkerAction,
    ) -> Result<bool, AppRequestErrorCode> {
        use crate::runtime::app_lifecycle::LifecycleError;
        let result = start_evicting_on_live_limit(
            action,
            |action| self.control_app_worker_once(owner, installation, action),
            || self.evict_idle_app(owner, installation),
        )
        .await;
        let outcome = result.map_err(|error| match error {
            LifecycleError::Busy | LifecycleError::LiveLimit => AppRequestErrorCode::Busy,
            LifecycleError::Storage | LifecycleError::Supervisor => {
                AppRequestErrorCode::StorageUnavailable
            }
            _ => AppRequestErrorCode::Conflict,
        })?;
        // Sync lifecycle eligibility with the worker lifecycle action without ever overriding
        // subscription/entitlement standing: Stop sets `UserStopped`; an accepted Start/Restart
        // lifts `UserStopped` -> `Allowed` immediately (even before the spawned owner thread
        // commits its start claim, re-arming stale schedules without burst when subscription is
        // active, while leaving an explicitly revoked subscription revoked).
        let now_ms = crate::session::unix_epoch_ms() as i64;
        let lift_user_stop = matches!(action, AppWorkerAction::Start | AppWorkerAction::Restart);
        let _ = self
            .sync_app_event_standing_from_lifecycle(owner, installation, lift_user_stop, now_ms)
            .await;
        Ok(outcome)
    }

    async fn control_app_worker_once(
        &self,
        owner: &str,
        installation: &str,
        action: AppWorkerAction,
    ) -> Result<bool, crate::runtime::app_lifecycle::LifecycleError> {
        let lifecycle = self.app_control().lifecycle().clone();
        let (owner, installation) = (owner.to_owned(), installation.to_owned());
        let handle = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || {
            if matches!(action, AppWorkerAction::Stop | AppWorkerAction::Restart) {
                lifecycle.stop_blocking(&owner, &installation)?;
            }
            if matches!(action, AppWorkerAction::Start | AppWorkerAction::Restart) {
                // An explicit user start re-enables an App after a user stop.
                let disposition = lifecycle.start_active_blocking(&owner, &installation, handle)?;
                return Ok(matches!(
                    disposition,
                    crate::runtime::app_lifecycle::StartDisposition::Starting { .. }
                ));
            }
            Ok(false)
        })
        .await
        .map_err(|_| crate::runtime::app_lifecycle::LifecycleError::Supervisor)?
    }

    /// The active release's verified catalog. Automations are durable
    /// configuration, so a stopped, failed or never-started App needs no worker.
    pub async fn app_catalog(
        &self,
        owner: &str,
        installation: &str,
    ) -> Result<std::sync::Arc<chariox_app_runtime::app_outbox::EventCatalog>, AppRequestErrorCode>
    {
        let store = self.owned.durable_state_store.clone();
        let (owner, installation) = (owner.to_owned(), installation.to_owned());
        let permit = self.app_control().try_admit()?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            store.active_app_event_catalog(&owner, &installation)
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
        .map_err(AppRequestErrorCode::from)
    }

    async fn app_worker_summary(
        &self,
        owner: String,
        installation: String,
    ) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
        let dormant = self.app_control().is_app_dormant(&owner, &installation);
        let store = self.owned.durable_state_store.clone();
        let id = installation.clone();
        let (status, dormant) = tokio::task::spawn_blocking(move || {
            let status = store.app_worker_status(&owner, &id)?;
            let dormant = if status.as_ref().is_some_and(|status| {
                status.phase == WorkerPhase::Stopped && (dormant || status.dormant)
            }) {
                store.app_worker_start_gate(&owner, &id)? == StartGate::Allowed
            } else {
                false
            };
            Ok::<_, crate::durable_state::app_worker_lifecycle::LifecycleStoreError>((
                status, dormant,
            ))
        })
        .await
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?
        .map_err(|_| AppRequestErrorCode::StorageUnavailable)?;
        let worker = match status {
            None => AppWorkerSummary {
                installation_id: installation,
                phase: AppWorkerPhase::NotStarted,
                enabled: true,
                failure: None,
                updated_at_ms: None,
            },
            Some(status) => AppWorkerSummary {
                installation_id: installation,
                phase: worker_phase(&status, dormant),
                enabled: status.desired_running,
                failure: status.failure,
                updated_at_ms: Some(status.updated_ms),
            },
        };
        Ok(LocalDaemonResponse::AppWorker { worker })
    }

    /// The one way a sign-in of an App starts, whoever asks: the person in the App, one of their
    /// agents, the command line or another of their machines. The caller picks one of the
    /// sign-ins the App's signed package offers and says for which account; nothing else.
    pub async fn start_app_oauth_flow(
        &self,
        owner: String,
        origin_client: Option<crate::runtime::ui_surface::UiClient>,
        asker: SignInAsker,
        request: &crate::local::StartAppOAuthRequest,
    ) -> LocalDaemonResponse {
        let caps = match self
            .app_account_capabilities(&owner, &request.installation_id)
            .await
        {
            Ok(caps) => caps,
            Err(code) => return failed(code),
        };
        let Some(sign_in) = caps
            .sign_in
            .into_iter()
            .find(|sign_in| sign_in.id == request.sign_in)
        else {
            return failed(AppRequestErrorCode::InvalidRequest);
        };
        let email = request.email.trim();
        let credential_id = format!(
            "{}{}-{}-{}",
            crate::credential::SIGN_IN_PREFIX,
            request.installation_id,
            sign_in.provider,
            request.account
        );
        if !super::app_account_runtime::account_name(&request.account)
            || !mail_address(email)
            || credential_id.len() > 128
        {
            return failed(AppRequestErrorCode::InvalidRequest);
        }
        let session_id = match request.present_in_session_id.as_deref() {
            Some("") => String::new(),
            Some(session_id) => {
                let Ok(session) = self.owned.session_store.get_session(session_id) else {
                    return failed(AppRequestErrorCode::NotFound);
                };
                if session.status() == crate::session::SessionStatus::Ended
                    || !self.is_room_member(&session, &owner)
                {
                    return failed(AppRequestErrorCode::InvalidRequest);
                }
                session_id.to_owned()
            }
            None => self.oauth_presentation_session(&owner),
        };
        // An account keeps its address: a sign-in as somebody else needs a name of its own.
        let store = self.owned.durable_state_store.clone();
        let (of, installation, account) = (
            owner.clone(),
            request.installation_id.clone(),
            request.account.clone(),
        );
        let bound =
            tokio::task::spawn_blocking(move || store.app_account(&of, &installation, &account))
                .await;
        let Ok(Ok(bound)) = bound else {
            return failed(AppRequestErrorCode::StorageUnavailable);
        };
        let Ok(entries) = crate::credential::load_user_credentials() else {
            return failed(AppRequestErrorCode::StorageUnavailable);
        };
        let kept = entries.iter().find(|entry| entry.id == credential_id);
        let another_address = |entry: &crate::config::UserCredentialConfig| {
            matches!(&entry.injection, crate::config::UserCredentialInjectionConfig::Basic { username }
                if username.contains('@') && !username.eq_ignore_ascii_case(email))
        };
        if kept.is_some_and(|entry| {
            crate::runtime::app_oauth::oauth_credential_slot_conflicts(entry, &sign_in.provider)
        }) || entries
            .iter()
            .filter(|entry| {
                entry.id == credential_id
                    || bound
                        .as_ref()
                        .is_some_and(|bound| bound.vault_credential_id == entry.id)
            })
            .any(another_address)
        {
            return failed(AppRequestErrorCode::Conflict);
        }
        let pre_existing_credential = kept.is_some();
        let tcp_endpoints: Vec<_> = sign_in
            .endpoints
            .iter()
            .map(|endpoint| crate::local::AppAccountEndpoint {
                host: endpoint.host.clone(),
                port: endpoint.port,
                starttls: endpoint.starttls,
            })
            .collect();
        let vault_config = self
            .owned
            .config_projection
            .snapshot()
            .user_config
            .credential_vault
            .clone();
        let vault_store = std::sync::Arc::new(KernelVaultOAuthFlowStore { vault_config });
        let params = crate::runtime::app_oauth::StartOAuthFlowParams {
            owner: owner.clone(),
            installation_id: request.installation_id.clone(),
            provider_id: sign_in.provider.clone(),
            vault_credential_id: credential_id.clone(),
            scopes: sign_in.scopes,
            allowed_hosts: tcp_endpoints
                .iter()
                .map(|endpoint| endpoint.host.clone())
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect(),
            login_hint: Some(email.to_owned()),
            callback_timeout: None,
        };
        match self
            .app_control()
            .oauth_flows()
            .start_flow(
                params,
                std::sync::Arc::clone(&vault_store)
                    as std::sync::Arc<dyn crate::runtime::app_oauth::OAuthVaultFlowStore>,
            )
            .await
        {
            Ok(snap) => {
                let (app_id, app_display_name) = self
                    .resolve_oauth_app_identity(&owner, &request.installation_id)
                    .await;
                self.spawn_app_oauth_presentation(
                    super::app_oauth_presentation::AppOAuthPresentationSpec {
                        owner,
                        origin_client,
                        asker,
                        session_id,
                        installation_id: request.installation_id.clone(),
                        app_id,
                        app_display_name,
                        provider_id: snap.provider_id.clone(),
                        email: email.to_owned(),
                        flow_id: snap.flow_id.clone(),
                        authorization_url: snap.authorization_url.clone(),
                        vault_credential_id: credential_id,
                        tcp_endpoints,
                        account: request.account.clone(),
                        credential: sign_in.credential,
                        pre_existing_credential,
                        vault_store,
                    },
                );
                LocalDaemonResponse::AppOAuthFlow(map_oauth_flow_summary(snap))
            }
            Err(err) => LocalDaemonResponse::AppOAuthFlow(crate::local::AppOAuthFlowSummary {
                flow_id: String::new(),
                installation_id: request.installation_id.clone(),
                provider_id: sign_in.provider,
                status: crate::local::AppOAuthFlowStatus::Failed,
                authorization_url: String::new(),
                redirect_uri: String::new(),
                vault_credential_id: None,
                error_code: Some(err.code.as_str().to_owned()),
                error_message: Some(err.message),
                binding_status: None,
                bound_account: None,
            }),
        }
    }

    /// A sign-in the App's own backend starts, inside an action the person confirmed. The card of
    /// a built-in App already named the address and the servers, so no second one follows; any
    /// other App wrote its card itself, and the kernel asks with its own.
    pub async fn start_sign_in_for_app(
        &self,
        owner: String,
        installation: String,
        by_agent: Option<String>,
        input: serde_json::Value,
    ) -> Result<serde_json::Value, crate::local::AppViewChannelError> {
        use super::app_view_runtime::view_error;
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields, rename_all = "camelCase")]
        struct Input {
            sign_in: String,
            account: String,
            email: String,
        }
        let Ok(input) = serde_json::from_value::<Input>(input) else {
            return Err(view_error(
                "INVALID_INPUT",
                "Name a sign-in, an account and its address.",
            ));
        };
        if let Some(agent) = by_agent
            .as_deref()
            .filter(|id| self.owned.agent_store.get_agent(id).is_ok())
        {
            if let Err(reason) = self.require_owners_consent_of_agent(agent) {
                return Err(view_error("vault_change_owner_only", &reason));
            }
        }
        let store = self.owned.durable_state_store.clone();
        let (of, app) = (owner.clone(), installation.clone());
        let built_in =
            tokio::task::spawn_blocking(move || store.app_installation_is_kernel_pinned(&of, &app))
                .await
                .is_ok_and(|pinned| pinned.unwrap_or(false));
        let asker = match by_agent {
            Some(_) if built_in => SignInAsker::Confirmed,
            Some(agent) => SignInAsker::Agent(self.agent_notice_name(&agent)),
            None => SignInAsker::Person,
        };
        let request = crate::local::StartAppOAuthRequest {
            installation_id: installation,
            sign_in: input.sign_in,
            account: input.account,
            email: input.email,
            present_in_session_id: None,
        };
        match Box::pin(self.start_app_oauth_flow(owner, None, asker, &request)).await {
            LocalDaemonResponse::AppOAuthFlow(flow) if flow.error_code.is_none() => {
                Ok(serde_json::json!({ "flowId": flow.flow_id }))
            }
            LocalDaemonResponse::AppOAuthFlow(flow) => Err(view_error(
                flow.error_code.as_deref().unwrap_or("provider_error"),
                flow.error_message
                    .as_deref()
                    .unwrap_or("The sign-in did not start."),
            )),
            LocalDaemonResponse::AppRequestFailed {
                code: AppRequestErrorCode::Conflict,
            } => Err(view_error(
                "ACCOUNT_IN_USE",
                "This account name already belongs to another address.",
            )),
            _ => Err(view_error("SIGN_IN_REFUSED", "The sign-in did not start.")),
        }
    }

    /// Where a sign-in of this App stands: answers when it ends, or after a while with `waiting`.
    pub async fn sign_in_result_for_app(
        &self,
        owner: &str,
        installation: &str,
        input: serde_json::Value,
    ) -> Result<serde_json::Value, crate::local::AppViewChannelError> {
        use crate::local::AppOAuthBindingStatus as Binding;
        use crate::runtime::app_oauth::OAuthFlowState;
        let unknown = || super::app_view_runtime::view_error("NOT_FOUND", "No such sign-in.");
        let mut flow = input["flowId"]
            .as_str()
            .and_then(|id| self.app_control().oauth_flows().subscribe_flow(owner, id))
            .filter(|flow| flow.borrow().installation_id == installation)
            .ok_or_else(unknown)?;
        let ended = |flow: &crate::runtime::app_oauth::OAuthFlowSnapshot| {
            flow.state == OAuthFlowState::Failed
                || matches!(
                    flow.binding_status,
                    Some(Binding::Bound | Binding::Denied | Binding::Failed)
                )
        };
        let _ =
            tokio::time::timeout(std::time::Duration::from_secs(20), flow.wait_for(ended)).await;
        let flow = flow.borrow().clone();
        Ok(match (&flow.bound_account, ended(&flow)) {
            (Some(account), _) => serde_json::json!({
                "status": "connected", "bindingId": account.vault_binding_id,
            }),
            (None, true) => serde_json::json!({
                "status": "failed",
                "errorCode": flow.error_code.unwrap_or_else(|| "not_connected".into()),
            }),
            (None, false) => serde_json::json!({ "status": "waiting" }),
        })
    }

    async fn resolve_oauth_app_identity(
        &self,
        owner: &str,
        installation_id: &str,
    ) -> (Option<String>, String) {
        let store = self.owned.durable_state_store.clone();
        let owner_owned = owner.to_owned();
        let install_owned = installation_id.to_owned();
        let record = tokio::task::spawn_blocking(move || {
            store
                .get_app_installation(&owner_owned, &install_owned)
                .ok()
        })
        .await
        .ok()
        .flatten();
        match record {
            Some(installation) => {
                let display_name = installation
                    .data_release()
                    .and_then(|data| data.release.display_name.clone())
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| {
                        super::app_oauth_presentation::friendly_app_name_from_id(
                            &installation.app_id,
                        )
                    });
                (Some(installation.app_id), display_name)
            }
            None => (None, "this app".to_owned()),
        }
    }
}

/// One address, as a provider's sign-in page takes it.
fn mail_address(text: &str) -> bool {
    text.len() <= 254
        && !text.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        && text.split_once('@').is_some_and(|(name, domain)| {
            !name.is_empty() && !domain.is_empty() && !domain.contains('@')
        })
}

struct KernelVaultOAuthFlowStore {
    vault_config: crate::config::UserCredentialVaultConfig,
}

impl crate::runtime::app_oauth::OAuthVaultFlowStore for KernelVaultOAuthFlowStore {
    fn load_client_config(
        &self,
        vault_key: &str,
    ) -> Result<
        Option<crate::runtime::app_oauth::OAuthClientVaultConfig>,
        crate::runtime::app_oauth::OAuthError,
    > {
        let Ok(credentials) = crate::credential::load_user_credentials() else {
            return Ok(None);
        };
        let Ok(service) =
            crate::secret::RuntimeSecretService::with_vault_config(credentials, &self.vault_config)
        else {
            return Ok(None);
        };
        let lookup = |key: &str| -> Result<
            Option<zeroize::Zeroizing<String>>,
            crate::runtime::app_oauth::OAuthError,
        > {
            match service.vault_secret_for_oauth_client(key) {
                Ok(val) => Ok(val),
                // Several entries match: tell the owner which key to clean up instead of asking them
                // to store a client they already stored.
                Err(crate::error::DaemonError::LocalTransport {
                    operation: "oauth_client_lookup",
                    message,
                }) => Err(crate::runtime::app_oauth::OAuthError::new(
                    crate::runtime::app_oauth::OAuthErrorCode::ClientNotConfigured,
                    None,
                    message,
                    false,
                )),
                Err(_) => Ok(None),
            }
        };
        let mut parsed = lookup(vault_key)?
            .and_then(|raw| crate::runtime::app_oauth::OAuthClientVaultConfig::parse(raw.as_str()));
        let needs_client_id = parsed
            .as_ref()
            .is_none_or(|cfg| cfg.client_id.trim().is_empty());
        if needs_client_id {
            let companion_id_key = format!("{vault_key}-id");
            if let Some(client_id) = lookup(&companion_id_key)?.and_then(|raw| {
                crate::runtime::app_oauth::OAuthClientVaultConfig::parse_client_id(raw.as_str())
            }) {
                match parsed.as_mut() {
                    Some(cfg) => cfg.client_id = client_id,
                    None => {
                        parsed = Some(crate::runtime::app_oauth::OAuthClientVaultConfig {
                            client_id,
                            client_secret: None,
                        });
                    }
                }
            }
        }
        Ok(parsed)
    }

    fn store_oauth_credential(
        &self,
        credential_id: &str,
        allowed_hosts: &[String],
        username: Option<&str>,
        credential: &crate::runtime::app_oauth::StoredOAuthCredential,
    ) -> Result<(), crate::runtime::app_oauth::OAuthError> {
        use crate::config::{
            UserCredentialConfig, UserCredentialInjectionConfig, UserCredentialMetadataConfig,
            UserCredentialSourceConfig, UserCredentialUse,
        };
        use crate::runtime::app_oauth::{OAuthError, OAuthErrorCode};

        let registry = crate::credential::CharioxCredentialRegistry::user().map_err(|e| {
            OAuthError::account_unavailable(format!("Failed opening credential registry: {e}"))
        })?;
        let existing = crate::credential::load_user_credentials().unwrap_or_default();
        if let Some(conflict) = existing.iter().find(|c| c.id == credential_id) {
            if crate::runtime::app_oauth::oauth_credential_slot_conflicts(
                conflict,
                &credential.provider_id,
            ) {
                return Err(OAuthError::new(
                    OAuthErrorCode::ProviderError,
                    Some(&credential.provider_id),
                    "Vault credential ID already exists for another credential or provider",
                    false,
                ));
            }
        }
        let service =
            crate::secret::RuntimeSecretService::with_vault_config(existing, &self.vault_config)
                .map_err(|e| {
                    let msg = e.to_string();
                    if msg.to_ascii_lowercase().contains("lock") {
                        OAuthError::vault_locked(
                            "Chariox Vault is locked; unlock Vault to save OAuth token",
                        )
                    } else {
                        OAuthError::account_unavailable(msg)
                    }
                })?;
        let serialized =
            zeroize::Zeroizing::new(serde_json::to_string(credential).map_err(|_| {
                OAuthError::new(
                    OAuthErrorCode::ProviderError,
                    Some(&credential.provider_id),
                    "Failed serializing OAuth credential",
                    false,
                )
            })?);
        let config = UserCredentialConfig {
            id: credential_id.to_owned(),
            description: Some(format!("OAuth 2.0 credential ({})", credential.provider_id)),
            source: UserCredentialSourceConfig::Vault {
                key: credential_id.to_owned(),
            },
            allowed_hosts: allowed_hosts.to_vec(),
            allowed_uses: vec![UserCredentialUse::Connector],
            injection: UserCredentialInjectionConfig::Basic {
                username: username.unwrap_or_default().to_owned(),
            },
            metadata: Some(UserCredentialMetadataConfig {
                created_by_kind: Some("app_oauth".to_owned()),
                provider: Some(credential.provider_id.clone()),
                ..Default::default()
            }),
        };
        let stored = registry.get(credential_id).and_then(|previous| {
            registry.store_sign_in(config.clone())?;
            let stored = service.upsert_vault_backed_credential_with_secret(
                &registry,
                config,
                serialized.as_str(),
                true,
            );
            if stored.is_err() {
                // The value was not kept (a locked Vault): neither is what was written about it.
                let _ = match previous {
                    Some(previous) => registry.store_sign_in(previous),
                    None => registry.remove(credential_id),
                };
            }
            stored
        });
        stored.map(|_| ()).map_err(|e| {
            let msg = e.to_string();
            if msg.to_ascii_lowercase().contains("lock") {
                OAuthError::vault_locked(
                    "Chariox Vault is locked; unlock Vault to save OAuth token",
                )
            } else {
                OAuthError::account_unavailable(msg)
            }
        })
    }

    fn delete_oauth_credential(
        &self,
        credential_id: &str,
    ) -> Result<(), crate::runtime::app_oauth::OAuthError> {
        use crate::runtime::app_oauth::OAuthError;
        let registry = crate::credential::CharioxCredentialRegistry::user().map_err(|e| {
            OAuthError::account_unavailable(format!("Failed opening credential registry: {e}"))
        })?;
        let Ok((removed, _)) = registry.remove(credential_id) else {
            return Ok(());
        };
        if let crate::config::UserCredentialSourceConfig::Vault { key } = removed.source {
            let shared = registry
                .other_handle_using_vault_key(&key, credential_id)
                .ok()
                .flatten()
                .is_some();
            if !shared {
                let existing = crate::credential::load_user_credentials().unwrap_or_default();
                if let Ok(service) = crate::secret::RuntimeSecretService::with_vault_config(
                    existing,
                    &self.vault_config,
                ) {
                    let _ = service.delete_vault_secret(&key);
                }
            }
        }
        Ok(())
    }
}

pub fn map_oauth_flow_summary(
    snap: crate::runtime::app_oauth::OAuthFlowSnapshot,
) -> crate::local::AppOAuthFlowSummary {
    use crate::local::{AppOAuthFlowStatus, AppOAuthFlowSummary};
    use crate::runtime::app_oauth::OAuthFlowState;
    AppOAuthFlowSummary {
        flow_id: snap.flow_id,
        installation_id: snap.installation_id,
        provider_id: snap.provider_id,
        status: match snap.state {
            OAuthFlowState::AwaitingCallback => AppOAuthFlowStatus::AwaitingCallback,
            OAuthFlowState::Exchanging => AppOAuthFlowStatus::Exchanging,
            OAuthFlowState::Completed => AppOAuthFlowStatus::Completed,
            OAuthFlowState::Failed => AppOAuthFlowStatus::Failed,
        },
        authorization_url: snap.authorization_url,
        redirect_uri: snap.redirect_uri,
        vault_credential_id: snap.vault_credential_id,
        error_code: snap.error_code,
        error_message: snap.error_message,
        binding_status: snap.binding_status,
        bound_account: snap.bound_account,
    }
}

/// An idle-stopped worker restarts on use (Dormant); a user stop does not.
fn worker_phase(status: &WorkerStatus, dormant: bool) -> AppWorkerPhase {
    match status.phase {
        WorkerPhase::Starting => AppWorkerPhase::Starting,
        WorkerPhase::Running => AppWorkerPhase::Running,
        WorkerPhase::Stopped if dormant => AppWorkerPhase::Dormant,
        WorkerPhase::Stopped => AppWorkerPhase::Stopped,
        WorkerPhase::Failed if status.is_quarantined() => AppWorkerPhase::Quarantined,
        WorkerPhase::Failed => AppWorkerPhase::Failed,
    }
}

fn budget() -> AppOperationBudget {
    AppOperationBudget::from_supervisor(|| false)
}

pub fn summary(value: &AutomationConfiguration) -> AppAutomationSummary {
    AppAutomationSummary {
        target_kind: match value.target.kind {
            chariox_app_runtime::app_outbox::AutomationTargetKind::Workflow => {
                crate::local::WorkflowNotificationTargetKind::WorkflowEndpoint
            }
            chariox_app_runtime::app_outbox::AutomationTargetKind::Agent => {
                crate::local::WorkflowNotificationTargetKind::Agent
            }
        },
        automation_id: value.automation_id.clone(),
        revision: value.revision,
        event_name: value.event_name.clone(),
        event_version: value.event_version,
        session_id: value.target.session_id.clone(),
        publication_id: value.target.publication_id.clone(),
        endpoint_id: value.target.endpoint_id.clone(),
        queue_id: value.target.queue_id.clone(),
        scheduled: value.scheduled,
        status: match value.status {
            AutomationStatus::Active => AppAutomationStatus::Active,
            AutomationStatus::Paused => AppAutomationStatus::Paused,
            AutomationStatus::Broken => AppAutomationStatus::Broken,
            AutomationStatus::Disabled => AppAutomationStatus::Disabled,
        },
    }
}

fn automation_error(
    error: crate::durable_state::app_automations::AppAutomationError,
) -> AppRequestErrorCode {
    use crate::durable_state::app_automations::AppAutomationError as E;
    use chariox_app_runtime::app_outbox::OutboxError as O;
    match error {
        E::Stopped(_) => AppRequestErrorCode::Busy,
        E::Outbox(O::Conflict) | E::TargetChanged => AppRequestErrorCode::Conflict,
        E::Outbox(O::NotFound) | E::NotOwner => AppRequestErrorCode::NotFound,
        E::Unauthorized => AppRequestErrorCode::Unauthorized,
        E::Outbox(O::Limit | O::Full) => AppRequestErrorCode::LimitExceeded,
        E::Outbox(O::Invalid | O::Schema | O::Catalog(_) | O::Inactive | O::TooOld)
        | E::InvalidTarget => AppRequestErrorCode::InvalidRequest,
        E::Storage(
            crate::error::DaemonError::SessionNotFound { .. }
            | crate::error::DaemonError::WorkflowNotFound { .. }
            | crate::error::DaemonError::WorkflowEndpointNotFound { .. }
            | crate::error::DaemonError::WorkflowPublicationNotFound { .. },
        ) => AppRequestErrorCode::NotFound,
        E::Outbox(O::Database(_) | O::Corrupt) | E::Storage(_) => {
            AppRequestErrorCode::StorageUnavailable
        }
    }
}

/// A start or restart that finds every live worker slot taken evicts one idle
/// worker and tries once more as a plain start: a restart's stop already ran.
async fn start_evicting_on_live_limit<Control, ControlFuture, Evict, EvictFuture>(
    action: AppWorkerAction,
    mut control: Control,
    evict: Evict,
) -> Result<bool, crate::runtime::app_lifecycle::LifecycleError>
where
    Control: FnMut(AppWorkerAction) -> ControlFuture,
    ControlFuture:
        std::future::Future<Output = Result<bool, crate::runtime::app_lifecycle::LifecycleError>>,
    Evict: FnOnce() -> EvictFuture,
    EvictFuture: std::future::Future<Output = ()>,
{
    use crate::runtime::app_lifecycle::LifecycleError;
    match control(action).await {
        Err(LifecycleError::LiveLimit)
            if matches!(action, AppWorkerAction::Start | AppWorkerAction::Restart) =>
        {
            evict().await;
            control(AppWorkerAction::Start).await
        }
        result => result,
    }
}

fn failed(code: AppRequestErrorCode) -> LocalDaemonResponse {
    LocalDaemonResponse::AppRequestFailed { code }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::app_lifecycle::LifecycleError;

    fn status(phase: WorkerPhase, failures: u32) -> WorkerStatus {
        WorkerStatus {
            generation: 1,
            attempt: "attempt".into(),
            phase,
            desired_running: true,
            dormant: false,
            failure: None,
            updated_ms: 1,
            failures,
        }
    }

    #[test]
    fn only_an_idle_stop_reports_dormant() {
        assert_eq!(
            worker_phase(&status(WorkerPhase::Stopped, 0), true),
            AppWorkerPhase::Dormant
        );
        assert_eq!(
            worker_phase(&status(WorkerPhase::Stopped, 0), false),
            AppWorkerPhase::Stopped
        );
        let mut restored = status(WorkerPhase::Stopped, 0);
        restored.dormant = true;
        assert_eq!(worker_phase(&restored, true), AppWorkerPhase::Dormant);
        // A retained durable flag alone cannot override refused authority.
        assert_eq!(worker_phase(&restored, false), AppWorkerPhase::Stopped);
        assert_eq!(
            worker_phase(&status(WorkerPhase::Running, 0), true),
            AppWorkerPhase::Running
        );
        assert_eq!(
            worker_phase(&status(WorkerPhase::Failed, 1), true),
            AppWorkerPhase::Failed
        );
    }

    /// Drives the live-limit retry with scripted start results; returns the
    /// outcome, the actions tried and whether an eviction ran.
    fn drive(
        action: AppWorkerAction,
        results: Vec<Result<bool, LifecycleError>>,
    ) -> (Result<bool, LifecycleError>, Vec<AppWorkerAction>, bool) {
        let results = std::cell::RefCell::new(results.into_iter());
        let tried = std::cell::RefCell::new(Vec::new());
        let evicted = std::cell::Cell::new(false);
        let result = futures_util::FutureExt::now_or_never(start_evicting_on_live_limit(
            action,
            |action| {
                tried.borrow_mut().push(action);
                std::future::ready(results.borrow_mut().next().unwrap())
            },
            || {
                evicted.set(true);
                std::future::ready(())
            },
        ))
        .unwrap();
        (result, tried.into_inner(), evicted.get())
    }

    #[test]
    fn a_start_at_the_live_limit_evicts_an_idle_worker_and_starts() {
        let (result, tried, evicted) = drive(
            AppWorkerAction::Start,
            vec![Err(LifecycleError::LiveLimit), Ok(true)],
        );
        assert!(matches!(result, Ok(true)));
        assert!(evicted);
        assert_eq!(tried, [AppWorkerAction::Start, AppWorkerAction::Start]);
    }

    #[test]
    fn a_start_with_nothing_evictable_stays_at_the_live_limit() {
        let (result, tried, evicted) = drive(
            AppWorkerAction::Start,
            vec![
                Err(LifecycleError::LiveLimit),
                Err(LifecycleError::LiveLimit),
            ],
        );
        assert!(matches!(result, Err(LifecycleError::LiveLimit)));
        assert!(evicted);
        assert_eq!(tried.len(), 2, "one retry only");
    }

    #[test]
    fn a_restart_at_the_live_limit_retries_as_a_plain_start() {
        let (result, tried, _) = drive(
            AppWorkerAction::Restart,
            vec![Err(LifecycleError::LiveLimit), Ok(true)],
        );
        assert!(matches!(result, Ok(true)));
        assert_eq!(tried, [AppWorkerAction::Restart, AppWorkerAction::Start]);
    }

    #[test]
    fn only_the_live_limit_triggers_an_eviction() {
        for (action, error) in [
            (AppWorkerAction::Start, LifecycleError::Busy),
            (AppWorkerAction::Stop, LifecycleError::LiveLimit),
        ] {
            let (_, tried, evicted) = drive(action, vec![Err(error)]);
            assert!(!evicted);
            assert_eq!(tried.len(), 1);
        }
    }

    #[test]
    fn quarantine_is_distinct_from_backoff_and_only_applies_to_failed_workers() {
        for dormant in [false, true] {
            for failures in [0, 1, 2, 3] {
                assert_eq!(
                    worker_phase(&status(WorkerPhase::Failed, failures), dormant),
                    AppWorkerPhase::Failed
                );
            }
            for failures in [4, 5, u32::MAX] {
                assert_eq!(
                    worker_phase(&status(WorkerPhase::Failed, failures), dormant),
                    AppWorkerPhase::Quarantined
                );
                assert_eq!(
                    worker_phase(&status(WorkerPhase::Running, failures), dormant),
                    AppWorkerPhase::Running
                );
                assert_eq!(
                    worker_phase(&status(WorkerPhase::Starting, failures), dormant),
                    AppWorkerPhase::Starting
                );
            }
        }
        assert_eq!(
            worker_phase(&status(WorkerPhase::Stopped, 4), false),
            AppWorkerPhase::Stopped
        );
    }

    #[test]
    fn load_client_config_finds_vault_new_secret_entry_by_description() {
        use crate::config::{
            CredentialVaultBackend, UserCredentialConfig, UserCredentialInjectionConfig,
            UserCredentialSourceConfig, UserCredentialUse, UserCredentialVaultConfig,
        };
        use crate::runtime::app_oauth::OAuthVaultFlowStore;

        crate::test_support::isolated_env_test!();
        let temp = crate::test_support::TestTempDir::new("r1358-oauth-vault");
        let vault_path = temp.path().join("vault.enc");
        crate::secret::unlock_chariox_encrypted_vault(
            &vault_path,
            "test-passkey-r1358",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        let vault_config = UserCredentialVaultConfig {
            backend: CredentialVaultBackend::CharioxEncrypted,
            service: "chariox-r1358-test".to_string(),
            path: vault_path.to_string_lossy().into_owned(),
            ..UserCredentialVaultConfig::default()
        };
        let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
        let service =
            crate::secret::RuntimeSecretService::with_vault_config(vec![], &vault_config).unwrap();
        let google_json = r#"{"installed":{"client_id":"r1358-client.apps.googleusercontent.com","client_secret":"GOCSPX-r1358-secret"}}"#;
        let credential = UserCredentialConfig {
            id: "owner-bd1d799ce6d4c3d165b2ebd630c982aa".to_string(),
            description: Some("oauth-client-google".to_string()),
            source: UserCredentialSourceConfig::Vault {
                key: "owner-bd1d799ce6d4c3d165b2ebd630c982aa".to_string(),
            },
            allowed_hosts: vec![],
            allowed_uses: vec![UserCredentialUse::Browser],
            injection: UserCredentialInjectionConfig::Browser,
            metadata: None,
        };
        service
            .upsert_vault_backed_credential_with_secret(&registry, credential, google_json, true)
            .unwrap();

        let store = KernelVaultOAuthFlowStore { vault_config };
        let loaded = store
            .load_client_config("oauth-client-google")
            .ok()
            .flatten()
            .expect("load_client_config must resolve Vault -> New secret entry by description");
        assert_eq!(loaded.client_id, "r1358-client.apps.googleusercontent.com");
        assert_eq!(
            loaded.client_secret.as_deref().map(String::as_str),
            Some("GOCSPX-r1358-secret")
        );

        let _ = crate::secret::lock_chariox_encrypted_vault(&vault_path);
    }

    #[test]
    fn oauth_client_config_pairs_plain_captured_secret_with_companion_vault_client_id() {
        use crate::config::{CredentialVaultBackend, UserCredentialVaultConfig};
        use crate::runtime::app_oauth::OAuthVaultFlowStore;

        crate::test_support::isolated_env_test!();
        let temp = crate::test_support::TestTempDir::new("r1324-oauth-client-id");
        let vault_path = temp.path().join("vault.enc");
        crate::secret::unlock_chariox_encrypted_vault(
            &vault_path,
            "test-passkey-r1324",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        let vault_config = UserCredentialVaultConfig {
            backend: CredentialVaultBackend::CharioxEncrypted,
            service: "chariox-r1324-test".to_string(),
            path: vault_path.to_string_lossy().into_owned(),
            ..UserCredentialVaultConfig::default()
        };
        let service =
            crate::secret::RuntimeSecretService::with_vault_config(vec![], &vault_config).unwrap();
        service
            .set_vault_secret("oauth-client-google", "GOCSPX-row1324-plain-secret")
            .unwrap();
        service
            .set_vault_secret(
                "oauth-client-google-id",
                "row1324-public.apps.googleusercontent.com",
            )
            .unwrap();

        let store = KernelVaultOAuthFlowStore { vault_config };
        let loaded = store
            .load_client_config("oauth-client-google")
            .unwrap()
            .expect("plain captured secret must pair with companion oauth-client-google-id");
        assert_eq!(
            loaded.client_id,
            "row1324-public.apps.googleusercontent.com"
        );
        assert_eq!(
            loaded.client_secret.as_deref().map(String::as_str),
            Some("GOCSPX-row1324-plain-secret")
        );

        // Full downloaded JSON in oauth-client-google keeps its own client_id over the companion.
        service
            .set_vault_secret(
                "oauth-client-google",
                r#"{"installed":{"client_id":"json-id.apps.googleusercontent.com","client_secret":"GOCSPX-json-secret"}}"#,
            )
            .unwrap();
        let from_json = store
            .load_client_config("oauth-client-google")
            .unwrap()
            .expect("full JSON client config must remain authoritative");
        assert_eq!(from_json.client_id, "json-id.apps.googleusercontent.com");
        assert_eq!(
            from_json.client_secret.as_deref().map(String::as_str),
            Some("GOCSPX-json-secret")
        );

        // Public-client provider with only the companion -id key (no client secret).
        service
            .set_vault_secret("oauth-client-microsoft-id", "ms-public-client-r1324")
            .unwrap();
        let public_only = store
            .load_client_config("oauth-client-microsoft")
            .unwrap()
            .expect("companion -id key must work for public PKCE clients without a secret");
        assert_eq!(public_only.client_id, "ms-public-client-r1324");
        assert!(public_only.client_secret.is_none());

        let _ = crate::secret::lock_chariox_encrypted_vault(&vault_path);
    }

    #[test]
    fn load_client_config_reports_duplicate_vault_entries_instead_of_not_configured() {
        use crate::config::{
            CredentialVaultBackend, UserCredentialConfig, UserCredentialInjectionConfig,
            UserCredentialSourceConfig, UserCredentialUse, UserCredentialVaultConfig,
        };
        use crate::runtime::app_oauth::OAuthVaultFlowStore;

        crate::test_support::isolated_env_test!();
        let temp = crate::test_support::TestTempDir::new("r1358-oauth-vault-dup");
        let vault_path = temp.path().join("vault.enc");
        crate::secret::unlock_chariox_encrypted_vault(
            &vault_path,
            "test-passkey-r1358",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .unwrap();
        let vault_config = UserCredentialVaultConfig {
            backend: CredentialVaultBackend::CharioxEncrypted,
            service: "chariox-r1358-test".to_string(),
            path: vault_path.to_string_lossy().into_owned(),
            ..UserCredentialVaultConfig::default()
        };
        let registry = crate::credential::CharioxCredentialRegistry::user().unwrap();
        let service =
            crate::secret::RuntimeSecretService::with_vault_config(vec![], &vault_config).unwrap();
        let google_json = r#"{"installed":{"client_id":"r1358-client.apps.googleusercontent.com","client_secret":"GOCSPX-r1358-secret"}}"#;
        let credential = UserCredentialConfig {
            id: "owner-bd1d799ce6d4c3d165b2ebd630c982aa".to_string(),
            description: Some("oauth-client-google".to_string()),
            source: UserCredentialSourceConfig::Vault {
                key: "owner-bd1d799ce6d4c3d165b2ebd630c982aa".to_string(),
            },
            allowed_hosts: vec![],
            allowed_uses: vec![UserCredentialUse::Browser],
            injection: UserCredentialInjectionConfig::Browser,
            metadata: None,
        };
        let mut duplicate = credential.clone();
        duplicate.id = "owner-0f6c1a2b3c4d5e6f708192a3b4c5d6e7".to_string();
        duplicate.source = UserCredentialSourceConfig::Vault {
            key: duplicate.id.clone(),
        };
        service
            .upsert_vault_backed_credential_with_secret(&registry, credential, google_json, true)
            .unwrap();
        let service = crate::secret::RuntimeSecretService::with_vault_config(
            crate::credential::load_user_credentials().unwrap(),
            &vault_config,
        )
        .unwrap();
        service
            .upsert_vault_backed_credential_with_secret(&registry, duplicate, google_json, true)
            .unwrap();

        let store = KernelVaultOAuthFlowStore {
            vault_config: vault_config.clone(),
        };
        let Err(error) = store.load_client_config("oauth-client-google") else {
            panic!("two entries named oauth-client-google must not fall back to 'not configured'");
        };
        assert_eq!(
            error.code,
            crate::runtime::app_oauth::OAuthErrorCode::ClientNotConfigured
        );
        assert!(
            error
                .message
                .contains("multiple Vault entries match `oauth-client-google`"),
            "{}",
            error.message
        );
        assert!(!error.message.contains("GOCSPX"), "{}", error.message);

        let _ = crate::secret::lock_chariox_encrypted_vault(&vault_path);
    }
}
