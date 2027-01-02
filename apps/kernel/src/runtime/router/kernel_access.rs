// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::sync::Arc;

use super::CommandRouter;
use crate::error::DaemonError;
use crate::local::{KernelConnectionClass, LocalDaemonRequest, LocalDaemonResponse, OnBehalfOf};
use crate::runtime::command::{command_caller_user_id, KernelCommand};
use crate::runtime::command_latency::{log_command_completed, log_command_received, CommandTrace};
use crate::runtime::kernel_access::error;

fn denied(message: &str) -> DaemonError {
    DaemonError::MachineRequest {
        code: "kernel_access_denied".into(),
        message: message.into(),
    }
}

impl CommandRouter {
    /// A frontend request that an agent of the owner, or an outside agent they accepted, makes for
    /// them (row 2823).
    pub(crate) fn frontend_request_for_the_owner(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> bool {
        ((is_agent_frontend_request(request)
            || matches!(request, LocalDaemonRequest::AnswerUserDomainInteraction(_)))
            && (self.runtime_state.acts_in_the_owners_place(command)
                || self.runtime_state.is_owner_assistant(command)))
            || self
                .runtime_state
                .accepted_outside_agent_may(command, request)
    }

    pub(super) fn authorize_external_request(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        // These public routes are human frontend channels; agents use the
        // focus-admitted MCP seam. Refuse before generic session-grant lookup
        // so expired/foreign grants cannot flatten the same admission denial.
        // An external agent answers the person's cards outside any Room too.
        if !command.is_terminal_caller()
            && !(matches!(request, LocalDaemonRequest::AnswerUserDomainInteraction(_))
                && command.caller.connection_class == Some(KernelConnectionClass::ExternalAgent))
            && is_human_frontend_request(request)
            && !self.frontend_request_for_the_owner(command, request)
            // On a guest's words an agent of the owner still changes non-secret voice settings, but
            // not the live voice.
            && !(voice_settings_open_to_agents(request)
                && self.is_owner_agent_reach(command)
                && (!chooses_live_voice(request)
                    || self.runtime_state.carries_owners_consent(command)))
        {
            return Err(DaemonError::UserDomainRefused {
                reason: crate::error::UserDomainRefusalReason::NotGranted,
            });
        }
        if self.runtime_state.room_agent_tools_enabled()
            && !command.is_terminal_caller()
            && !self.runtime_state.acts_in_the_owners_place(command)
            && (matches!(
                request,
                LocalDaemonRequest::FocusAgent(_) | LocalDaemonRequest::CycleAgentFocus(_)
            ) || matches!(request, LocalDaemonRequest::GrantAgentExtension(grant) if grant.kind == crate::local::ExtensionKind::App))
        {
            return Err(crate::runtime::room_tool_admission::denied(
                "the focus and which agent has an App are the owner's and those of agents that act for them",
            ));
        }
        if let Some(authority) = command.external_grant_id() {
            self.runtime_state
                .authorize_external_request(&authority, request)?;
        }
        self.runtime_state
            .authorize_guest_turn_command(command, request)?;
        self.runtime_state
            .authorize_prompt_attachment_role(command, request)
    }

    pub(crate) fn kernel_local_socket_path(&self) -> std::path::PathBuf {
        self.config_projection.snapshot().local_socket_path
    }

    /// Row 1475: true when this kernel is not yet linked to Cloud (and has no configured relay
    /// owner), so a verified same-machine owner shell over `ws+unix://` can complete initial
    /// Cloud enrollment without blocking on `chariox access request` for a non-existent owner.
    ///
    /// Once `ConnectCloudRelay` establishes a relay token (or if a private relay is already
    /// configured), this bootstrap window closes immediately.
    pub(crate) fn allows_local_owner_unlinked_cloud_request(
        &self,
        request: &LocalDaemonRequest,
    ) -> bool {
        let config = self.config_projection.snapshot();
        if config.relay_url.is_some() && config.relay_token.is_some() {
            return false;
        }
        let active_cloud = crate::runtime::cloud_relay_control::active_cloud_profile(&config);
        match request {
            LocalDaemonRequest::StartCloudRelayLogin(_)
            | LocalDaemonRequest::PollCloudRelayLogin(_) => active_cloud.is_none(),
            // Immediately after PollCloudRelayLogin approves enrollment, the profile is persisted
            // with `token_expires_at_ms == None` and no relay token yet. Keep ConnectCloudRelay
            // (and read-only status checks) open until that first relay token connects the kernel.
            LocalDaemonRequest::ConnectCloudRelay(_)
            | LocalDaemonRequest::CloudRelayStatus(_)
            | LocalDaemonRequest::RelayStatus(_) => {
                active_cloud.is_none_or(|profile| profile.token_expires_at_ms.is_none())
            }
            _ => false,
        }
    }

    pub(crate) fn session_id_for_attachment_access(&self, id: &str) -> Option<String> {
        self.session_projection.session_id_for_attachment(id)
    }

    pub(super) fn audit_access_terminal_attempt(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        if command.caller.connection_class == Some(KernelConnectionClass::Terminal) {
            if let LocalDaemonRequest::RespondToInteraction(answer) = request {
                self.runtime_state.audit_access_terminal_attempt(
                    &command.caller.caller_id,
                    &command_caller_user_id(command),
                    &command.command_id,
                    answer,
                )?;
            }
        }
        Ok(())
    }

    pub(crate) fn kernel_gateway(&self) -> &Arc<crate::runtime::kernel_gateway::KernelGateway> {
        &self.kernel_gateway
    }

    pub(crate) async fn gateway_kernels_best_effort(&self) -> Vec<crate::local::GatewayKernel> {
        self.kernel_gateway.kernels().await.unwrap_or_default()
    }

    /// Protocol 1040 (row 509): populates `status.kernels` only when access is granted,
    /// listing this local kernel and every gateway-reachable owner/paired/managed kernel with
    /// why each is already covered. Never populates inventory for uncovered callers, and
    /// excludes revoked (`Unpaired`) pairings so the existing unpaired/re-pairing path stays
    /// authoritative.
    pub(crate) async fn populate_kernel_access_covered_kernels(
        &self,
        status: &mut crate::local::KernelAccessStatus,
    ) {
        if status.state != crate::local::KernelAccessHolderState::Granted {
            status.kernels.clear();
            return;
        }
        let external_grant = status.grant.is_some();
        let config = self.config_projection.snapshot();
        let own_machine_name = config.machine_name();
        let gateway_kernels = self.gateway_kernels_best_effort().await;
        status.kernels = covered_kernels_from_gateway(
            &config.daemon_id,
            own_machine_name.as_deref(),
            external_grant,
            gateway_kernels,
        );
    }

    /// True when `target` names this local kernel or a covered kernel currently listed in the
    /// gateway inventory (by `kernel_id`, `name`, or `machine_alias`). Revoked (`Unpaired`)
    /// pairings are excluded so requests targeting them stay on the existing unpaired path.
    pub(crate) async fn kernel_access_covers_target(&self, target: &str) -> bool {
        let config = self.config_projection.snapshot();
        let own_machine_name = config.machine_name();
        let gateway_kernels = self.gateway_kernels_best_effort().await;
        gateway_kernels_cover_target(
            &config.daemon_id,
            own_machine_name.as_deref(),
            &gateway_kernels,
            target,
        )
    }

    /// Row 405: the caller is the owner's live agent, dispatched by `dispatch_as_owner_agent`: a
    /// `KernelAgent` whose reach is the one its own running provider turn holds, for the kernel's
    /// owner. The downstream owner handlers (kernel files, grants, cards, machine watches) admit it
    /// like a terminal; payments and secrets were refused by `reach_need` before dispatch.
    fn is_owner_agent_reach(&self, command: &KernelCommand) -> bool {
        command.caller.connection_class == Some(KernelConnectionClass::KernelAgent)
            && command_caller_user_id(command) == self.config_projection.local_owner_user_id()
            && self
                .runtime_state
                .reach_for_id(&command.caller.caller_id)
                .is_some_and(|reach| {
                    command.provider_run_id.as_deref() == Some(reach.run_id.as_str())
                })
    }

    pub(super) async fn list_gateway_machines(
        &self,
        command: &KernelCommand,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        // Row 405 + row 614: an agent of the kernel's owner lists the owner's kernels too, so it can
        // name them in cross-kernel requests: the owner's live agent (`dispatch_as_owner_agent`) and
        // the agent's own shell with its per-run CLI credential (`chariox kernels`). Both are a
        // `KernelAgent` acting for the kernel's owner.
        let owner_agent = command.caller.connection_class
            == Some(KernelConnectionClass::KernelAgent)
            && command_caller_user_id(command) == self.config_projection.local_owner_user_id();
        if !owner_agent
            && !matches!(
                command.caller.connection_class,
                Some(KernelConnectionClass::Terminal | KernelConnectionClass::ExternalAgent)
            )
        {
            return Err(error(
                "only a Chariox terminal, a local grant holder or an agent of the kernel's owner can list kernels",
            ));
        }
        let kernels = self
            .kernel_gateway
            .kernels()
            .await
            .map_err(|failure| error(format!("{}: {}", failure.code(), failure.message())))?;
        Ok(LocalDaemonResponse::GatewayKernelsListed { kernels })
    }

    /// A sudo request another kernel's gateway forwarded for its agent, or that gateway
    /// reporting its grant ended. Only a request that names its origin gets here; the
    /// popup is this kernel's own, answered by this kernel's person with this kernel's passkey.
    pub(crate) async fn dispatch_remote_sudo(
        &self,
        command: &KernelCommand,
        on_behalf_of: &OnBehalfOf,
        request: &LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let trace = CommandTrace::from_command(command);
        log_command_received(&trace);
        let result = match crate::runtime::kernel_runtime_role_policy::ensure_public_request_allowed(
            &self.config_projection.snapshot(),
            request,
        ) {
            Err(refused) => Err(refused),
            Ok(()) => match request {
                LocalDaemonRequest::RequestKernelSudo(sudo) => {
                    self.runtime_state
                        .request_remote_kernel_sudo(on_behalf_of, sudo.clone())
                        .await
                }
                LocalDaemonRequest::RenewKernelSudoRequester(_) => {
                    Ok(LocalDaemonResponse::KernelSudoRequesterRenewed {
                        renewed: self.runtime_state.renew_remote_kernel_sudo(on_behalf_of),
                    })
                }
                _ => Ok(LocalDaemonResponse::KernelAccessRevoked {
                    revoked: self.runtime_state.end_remote_kernel_sudo(on_behalf_of),
                }),
            },
        };
        log_command_completed(&trace, &result);
        result
    }

    /// The transport already admitted the paired gateway. Retain its requester
    /// lease for the asynchronous pre-spawn continuation, through the normal router.
    pub(crate) async fn dispatch_gateway_exec(
        &self,
        command: KernelCommand,
        request: LocalDaemonRequest,
        origin: &OnBehalfOf,
        gateway_public_key: &str,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let mut scoped = self.clone();
        scoped.runtime_state = self
            .runtime_state
            .with_gateway_requester(origin, gateway_public_key)?;
        scoped.dispatch(command, request).await
    }

    /// The gateway's own requests: attachment heartbeats, kernel files and pairing.
    /// They follow the same role policy and command log as every public request.
    pub(super) async fn dispatch_machine_request(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Option<Result<LocalDaemonResponse, DaemonError>> {
        if !matches!(
            request,
            LocalDaemonRequest::HeartbeatAttachments(_)
                | LocalDaemonRequest::JoinKernelLink(_)
                | LocalDaemonRequest::ForgetGatewayKernel(_)
                | LocalDaemonRequest::StatKernelFile(_)
                | LocalDaemonRequest::ListKernelDirectory(_)
                | LocalDaemonRequest::ReadKernelFile(_)
                | LocalDaemonRequest::WriteKernelFile(_)
                | LocalDaemonRequest::TrashKernelFiles(_)
                | LocalDaemonRequest::RestoreKernelTrash(_)
                | LocalDaemonRequest::StartFileTransfer(_)
                | LocalDaemonRequest::GetFileTransfer(_)
                | LocalDaemonRequest::ListFileTransfers
                | LocalDaemonRequest::CancelFileTransfer(_)
                | LocalDaemonRequest::CreateFolderSync(_)
                | LocalDaemonRequest::ListFolderSyncs(_)
                | LocalDaemonRequest::GetFolderSyncStatus(_)
                | LocalDaemonRequest::SetFolderSyncPaused(_)
                | LocalDaemonRequest::RemoveFolderSync(_)
        ) {
            return None;
        }
        let trace = CommandTrace::from_command(command);
        log_command_received(&trace);
        let result = match crate::runtime::kernel_runtime_role_policy::ensure_public_request_allowed(
            &self.config_projection.snapshot(),
            request,
        ) {
            Err(refused) => Err(refused),
            Ok(()) => match request {
                LocalDaemonRequest::HeartbeatAttachments(heartbeat) => {
                    self.heartbeat_attachments(command, heartbeat).await
                }
                LocalDaemonRequest::JoinKernelLink(_)
                | LocalDaemonRequest::ForgetGatewayKernel(_) => {
                    self.machine_pairing(command, request).await
                }
                _ => self.machine_file(command, request).await,
            },
        };
        log_command_completed(&trace, &result);
        Some(result)
    }

    /// Records the terminal heartbeat of the caller's own attachments; any that
    /// is gone, in another session or owned by someone else is reported lapsed.
    pub(super) async fn heartbeat_attachments(
        &self,
        command: &KernelCommand,
        request: &crate::local::HeartbeatAttachmentsRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let owner = crate::runtime::command::command_caller_user_id(command);
        let mut lapsed = Vec::new();
        for attachment in &request.attachments {
            let mine = self
                .runtime_state
                .attachment_owner_user_id(&attachment.attachment_id)
                .await
                .is_ok_and(|id| id == owner);
            let alive = mine
                && self
                    .runtime_state
                    .record_terminal_attachment_heartbeat(
                        &attachment.session_id,
                        &attachment.attachment_id,
                        crate::session::unix_epoch_ms(),
                    )
                    .await
                    .is_ok();
            if !alive {
                lapsed.push(attachment.attachment_id.clone());
            }
        }
        Ok(LocalDaemonResponse::AttachmentsHeartbeated { lapsed })
    }

    /// Pairing the gateway with a kernel is open to the owner at a Chariox terminal and to every
    /// agent of the owner that acts for them (rows 1628, 2823), and refused to outside agents and on
    /// a guest's words. Forgetting one only reduces reach.
    async fn machine_pairing(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let as_owner =
            command_caller_user_id(command) == self.config_projection.local_owner_user_id();
        let agents_origin = self.runtime_state.agent_approval_origin(command);
        let owner = as_owner
            && (command.is_terminal_caller()
                || agents_origin.is_some()
                || matches!(request, LocalDaemonRequest::ForgetGatewayKernel(_)));
        if !owner {
            return Err(denied(
                "only the kernel's owner or an agent of theirs can pair a kernel",
            ));
        }
        let outcome = match request {
            LocalDaemonRequest::JoinKernelLink(join) => self
                .kernel_gateway
                .join(join.clone(), agents_origin)
                .await
                .map(|kernel| LocalDaemonResponse::GatewayKernelJoined { kernel }),
            LocalDaemonRequest::ForgetGatewayKernel(forget) => self
                .kernel_gateway
                .forget(&forget.name)
                .map(|kernel_id| LocalDaemonResponse::GatewayKernelForgotten { kernel_id }),
            _ => unreachable!("filtered above"),
        };
        outcome.map_err(|failure| DaemonError::MachineRequest {
            code: failure.code().into(),
            message: failure.message(),
        })
    }

    pub(crate) fn authorize_file_watch(
        &self,
        source: crate::runtime::command::KernelCommandSource,
        caller: crate::runtime::command::KernelCaller,
    ) -> Result<crate::machine_files::StateGuard, DaemonError> {
        let request = LocalDaemonRequest::StatKernelFile(crate::local::StatKernelFileRequest {
            path: "/".into(),
            with_sha256: false,
        });
        let mut command = KernelCommand::from_local_request_with_caller(
            "file-watch",
            source,
            caller,
            None,
            None,
            &request,
        );
        // Row 405: a subscription carries only its caller. The owner's live agent is a
        // `reach:<run>` identity; bind the run that identity names while it is live, so the
        // owner check below sees the same pair `dispatch_as_owner_agent` sets.
        if command.caller.connection_class == Some(KernelConnectionClass::KernelAgent) {
            command.provider_run_id = self
                .runtime_state
                .reach_for_id(&command.caller.caller_id)
                .map(|reach| reach.run_id);
        }
        crate::runtime::kernel_runtime_role_policy::ensure_public_request_allowed(
            &self.config_projection.snapshot(),
            &request,
        )?;
        self.authorize_external_request(&command, &request)?;
        self.authorize_relay_collaborator_request(&command, &request)?;
        if !(matches!(
            command.caller.connection_class,
            Some(KernelConnectionClass::Terminal | KernelConnectionClass::ExternalAgent)
        ) || self.is_owner_agent_reach(&command))
            || command_caller_user_id(&command) != self.config_projection.local_owner_user_id()
        {
            return Err(denied("only the kernel owner can watch machine files"));
        }
        Ok(self.runtime_state.machine_state_guard())
    }

    /// The kernel file requests belong to the kernel's owner, at a Chariox terminal
    /// or as a local grant holder (or the gateway acting for one).
    async fn machine_file(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        use crate::runtime::kernel_files as files;
        use crate::runtime::kernel_trash as trash;
        let owner = (matches!(
            command.caller.connection_class,
            Some(KernelConnectionClass::Terminal | KernelConnectionClass::ExternalAgent)
        ) || self.is_owner_agent_reach(command))
            && command_caller_user_id(command) == self.config_projection.local_owner_user_id();
        if !owner {
            return Err(denied(
                "only the kernel's owner at a Chariox terminal or as a local grant holder can use kernel files",
            ));
        }
        let state = &self.runtime_state;
        match request {
            LocalDaemonRequest::StartFileTransfer(r) => {
                return state
                    .start_file_transfer(r.clone())
                    .await
                    .map(|job| LocalDaemonResponse::FileTransfer { job });
            }
            LocalDaemonRequest::GetFileTransfer(r) => {
                return state
                    .get_file_transfer(r)
                    .map(|job| LocalDaemonResponse::FileTransfer { job });
            }
            LocalDaemonRequest::ListFileTransfers => {
                return Ok(LocalDaemonResponse::FileTransfers {
                    jobs: state.list_file_transfers(),
                });
            }
            LocalDaemonRequest::CancelFileTransfer(r) => {
                return state
                    .cancel_file_transfer(r)
                    .map(|job| LocalDaemonResponse::FileTransfer { job });
            }
            LocalDaemonRequest::CreateFolderSync(r) => {
                return state
                    .create_folder_sync(r.clone())
                    .await
                    .map(|sync| LocalDaemonResponse::FolderSync { sync });
            }
            LocalDaemonRequest::ListFolderSyncs(_) => {
                return Ok(LocalDaemonResponse::FolderSyncs {
                    syncs: state.list_folder_syncs(),
                });
            }
            LocalDaemonRequest::GetFolderSyncStatus(r) => {
                return state
                    .get_folder_sync_status(r)
                    .map(|sync| LocalDaemonResponse::FolderSync { sync });
            }
            LocalDaemonRequest::SetFolderSyncPaused(r) => {
                return state
                    .set_folder_sync_paused(r)
                    .await
                    .map(|sync| LocalDaemonResponse::FolderSync { sync });
            }
            LocalDaemonRequest::RemoveFolderSync(r) => {
                return state
                    .remove_folder_sync(r)
                    .map(|sync_id| LocalDaemonResponse::FolderSyncRemoved { sync_id });
            }
            _ => {}
        }
        let operation = state.begin_file_operation()?;
        let guard = state.machine_state_guard();
        // Point 15: re-check the Room file fence right before opening on a guest turn.
        let guest_fence_roots = if !state.owner_consent(command).carries_owners_consent() {
            let (agent_id, room) = state
                .guest_caller_agent_and_room(&command.caller)
                .ok_or_else(crate::runtime::state::guest_turn_gate::guest_turn_refusal)?;
            Some(state.room_file_fence_roots(&room, Some(&agent_id)))
        } else {
            None
        };
        let request = request.clone();
        // Hashing and copying a large file must not stall the request loop.
        let outcome = tokio::task::spawn_blocking(move || {
            if let Some(roots) = guest_fence_roots.as_deref() {
                let check = |path: &str| {
                    if crate::runtime::state::guest_turn_gate::path_in_room_file_fence(path, roots)
                    {
                        Ok(())
                    } else {
                        Err(crate::runtime::state::guest_turn_gate::guest_turn_refusal())
                    }
                };
                match &request {
                    LocalDaemonRequest::StatKernelFile(r) => check(&r.path)?,
                    LocalDaemonRequest::ListKernelDirectory(r) => check(&r.path)?,
                    LocalDaemonRequest::ReadKernelFile(r) => check(&r.path)?,
                    LocalDaemonRequest::WriteKernelFile(r) => check(&r.path)?,
                    LocalDaemonRequest::TrashKernelFiles(r) => {
                        for p in &r.paths {
                            check(p)?;
                        }
                    }
                    LocalDaemonRequest::RestoreKernelTrash(r) => {
                        for item in &r.items {
                            check(&item.path)?;
                        }
                    }
                    _ => {}
                }
            }
            match &request {
                LocalDaemonRequest::StatKernelFile(r) => files::stat(r, &guard),
                LocalDaemonRequest::ListKernelDirectory(r) => files::list(r, &guard),
                LocalDaemonRequest::ReadKernelFile(r) => files::read(r, &guard),
                LocalDaemonRequest::WriteKernelFile(r) => {
                    let result = files::write(r, &guard)?;
                    if let LocalDaemonResponse::KernelFileWritten { complete, .. } = &result {
                        operation.record_upload(r.upload_id, *complete);
                    }
                    Ok(result)
                }
                LocalDaemonRequest::TrashKernelFiles(r) => trash::trash(r, &guard),
                LocalDaemonRequest::RestoreKernelTrash(r) => trash::restore(r, &guard),
                _ => unreachable!("filtered above"),
            }
        })
        .await;
        outcome.unwrap_or_else(|join| Err(error(format!("kernel file task failed: {join}"))))
    }

    pub(super) fn dispatch_kernel_access(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Result<Option<LocalDaemonResponse>, DaemonError> {
        if matches!(
            request,
            LocalDaemonRequest::RequestKernelAccess(_)
                | LocalDaemonRequest::GetKernelAccessStatus(_)
                | LocalDaemonRequest::CoverKernelAccessProcess(_)
                | LocalDaemonRequest::CoverKernelAccessJob(_)
        ) {
            return Err(error(format!(
                "request access through ws+unix://{}; grants cannot be used over TCP or relay",
                self.kernel_local_socket_path().display()
            )));
        }
        if !matches!(
            request,
            LocalDaemonRequest::ListKernelAccessGrants(_)
                | LocalDaemonRequest::RevokeKernelAccessGrant(_)
                | LocalDaemonRequest::ListOwnerInteractions(_)
        ) {
            return Ok(None);
        }
        if !(matches!(
            command.caller.connection_class,
            Some(KernelConnectionClass::Terminal | KernelConnectionClass::ExternalAgent)
        ) || self.is_owner_agent_reach(command))
        {
            return Err(error(
                "only a Chariox terminal or local grant holder can list cards or access grants, or revoke grants",
            ));
        }
        let owner = command_caller_user_id(command);
        Ok(Some(match request {
            LocalDaemonRequest::ListKernelAccessGrants(_) => {
                let mut grants = self.runtime_state.list_kernel_access(&owner);
                grants.extend(self.runtime_state.list_agents_of_other_machines(&owner));
                LocalDaemonResponse::KernelAccessGrantsListed {
                    grants,
                    sudo_turns: self.runtime_state.list_sudo_turns(&owner),
                    durable_identities: self
                        .runtime_state
                        .list_durable_kernel_access_identities(&owner),
                }
            }
            LocalDaemonRequest::ListOwnerInteractions(_) => {
                LocalDaemonResponse::OwnerInteractionsListed {
                    interactions: self
                        .runtime_state
                        .list_owner_interactions_for(&owner, command),
                }
            }
            LocalDaemonRequest::RevokeKernelAccessGrant(request) => {
                let id = request.grant_id.as_deref();
                let (elsewhere, stored) =
                    self.runtime_state.take_back_from_other_machines(&owner, id);
                let taken_back = elsewhere.len();
                for agent in elsewhere {
                    self.kernel_gateway.pass_on_taken_back(agent);
                }
                let revoked =
                    self.runtime_state
                        .revoke_kernel_access(Some(&owner), id, "explicit_revoke")?;
                stored?;
                LocalDaemonResponse::KernelAccessRevoked {
                    revoked: revoked + taken_back,
                }
            }
            _ => unreachable!(),
        }))
    }
}

fn covered_kernels_from_gateway(
    own_id: &str,
    own_machine_name: Option<&str>,
    external_grant: bool,
    gateway_kernels: Vec<crate::local::GatewayKernel>,
) -> Vec<crate::local::KernelAccessCoveredKernel> {
    let own_name = gateway_kernels
        .iter()
        .find(|k| k.kernel_id == own_id)
        .map(|k| k.name.clone())
        .filter(|name| !name.trim().is_empty())
        .or_else(|| {
            own_machine_name
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| own_id.to_owned());
    let local_reason = if external_grant {
        "local kernel covered by active access grant"
    } else {
        "local kernel covered by owner's agent reach"
    };
    let mut covered = Vec::with_capacity(gateway_kernels.len() + 1);
    covered.push(crate::local::KernelAccessCoveredKernel {
        kernel_id: own_id.to_owned(),
        name: own_name,
        reason: local_reason.into(),
        via: None,
        status: Some(crate::local::GatewayKernelStatus::Online),
    });
    for kernel in gateway_kernels {
        if kernel.kernel_id == own_id
            || kernel.status == crate::local::GatewayKernelStatus::Unpaired
        {
            continue;
        }
        let reason = match (kernel.via, external_grant) {
            (crate::local::GatewayKernelVia::Hosted, true) => {
                "owner's kernel covered by active access grant (no new approval needed)"
            }
            (crate::local::GatewayKernelVia::Hosted, false) => {
                "owner's kernel covered by owner's agent reach (no new approval needed)"
            }
            (crate::local::GatewayKernelVia::SelfHosted, true) => {
                "paired kernel covered by active access grant (no new approval needed)"
            }
            (crate::local::GatewayKernelVia::SelfHosted, false) => {
                "paired kernel covered by owner's agent reach (no new approval needed)"
            }
        };
        covered.push(crate::local::KernelAccessCoveredKernel {
            kernel_id: kernel.kernel_id,
            name: kernel.name,
            reason: reason.into(),
            via: Some(kernel.via),
            status: Some(kernel.status),
        });
    }
    covered
}

fn gateway_kernels_cover_target(
    own_id: &str,
    own_machine_name: Option<&str>,
    gateway_kernels: &[crate::local::GatewayKernel],
    target: &str,
) -> bool {
    let target = target.trim();
    if target.is_empty() {
        return false;
    }
    if target == own_id
        || own_machine_name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            == Some(target)
    {
        return true;
    }
    gateway_kernels.iter().any(|kernel| {
        kernel.status != crate::local::GatewayKernelStatus::Unpaired
            && (kernel.kernel_id == target
                || kernel.name == target
                || kernel.machine_alias.as_deref() == Some(target))
    })
}

/// Rows 1142–1143: the Voice/Dictation settings commands (`open_to_agents`) the owner's own agent
/// runs through the `voice` room command. They stay in [`is_human_frontend_request`], so every
/// other caller (other agents, relay peers, App views, foreign grants) keeps being refused.
fn voice_settings_open_to_agents(request: &LocalDaemonRequest) -> bool {
    matches!(request, LocalDaemonRequest::Dictation(dictation) if dictation.open_to_agents())
        || matches!(request, LocalDaemonRequest::Voice(voice) if voice.open_to_agents())
}

/// Which service speaks and listens for the person, on their account there.
fn chooses_live_voice(request: &LocalDaemonRequest) -> bool {
    use crate::local::VoiceCommand;
    matches!(
        request,
        LocalDaemonRequest::Voice(voice) if matches!(
            voice.command,
            VoiceCommand::SetLiveVoice { .. } | VoiceCommand::SetTalkLiveVoice { .. }
        )
    )
}

/// The person's frontend channels that their agents use for them too, except on a guest's words.
pub(crate) fn is_agent_frontend_request(request: &LocalDaemonRequest) -> bool {
    use LocalDaemonRequest as R;
    crate::runtime::state::agent_app_view_request(request)
        || crate::runtime::state::kernel_access::policy::is_messages_set_rules(request)
        || matches!(
            request,
            R::Notes(_) | R::Dictation(_) | R::Voice(_) | R::VoiceConversation(_)
        )
}

/// The person's own frontend channels: their views, browser, notes, App views and cards outside
/// any Room. Only a terminal (the person's client, or the person's own gateway grant forwarded
/// from another machine) sends them; agents use the focus-admitted MCP seam.
pub(crate) fn is_human_frontend_request(request: &LocalDaemonRequest) -> bool {
    matches!(
        request,
        LocalDaemonRequest::OwnerView(_)
            | LocalDaemonRequest::KernelBrowser(_)
            | LocalDaemonRequest::RespondToHandoff(_)
            | LocalDaemonRequest::Notes(_)
            | LocalDaemonRequest::Dictation(_)
            | LocalDaemonRequest::Voice(_)
            | LocalDaemonRequest::VoiceConversation(_)
            | LocalDaemonRequest::CaptureVisibleRegion(_)
            | LocalDaemonRequest::ClientAppView(_)
            | LocalDaemonRequest::OpenUserAppView(_)
            | LocalDaemonRequest::ListUserAppViews(_)
            | LocalDaemonRequest::CloseUserAppView(_)
            | LocalDaemonRequest::GetUserAppViewFrontend(_)
            | LocalDaemonRequest::CallUserAppView(_)
            | LocalDaemonRequest::SubscribeUserAppViews(_)
            | LocalDaemonRequest::AppViewPrepareReady(_)
            | LocalDaemonRequest::GetAppViewOperation(_)
            | LocalDaemonRequest::AnswerUserDomainInteraction(_)
    ) || matches!(
        request,
        LocalDaemonRequest::InspectAppView(req) if req.session_id.is_empty()
    ) || matches!(
        request,
        LocalDaemonRequest::Call(call) if !call.open_to_agents()
    )
}

#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
mod user_domain_admission_tests {
    use super::*;
    use crate::runtime::command::KernelCommandSource;

    #[test]
    fn revoked_grants_and_transport_peers_get_the_same_bounded_frontend_refusal() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let app =
                crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
            let router = CommandRouter::with_interactive_capacity(
                std::sync::Arc::new(tokio::sync::Mutex::new(app)),
                4,
            );
            for request in [
                LocalDaemonRequest::KernelBrowser(crate::local::KernelBrowserRequest {
                    command: crate::local::KernelBrowserCommand::State,
                }),
                LocalDaemonRequest::ListUserAppViews(crate::local::ListUserAppViewsRequest {}),
            ] {
                for class in [
                    KernelConnectionClass::ExternalAgent,
                    KernelConnectionClass::KernelAgent,
                    KernelConnectionClass::RelayPeer,
                    KernelConnectionClass::Unauthenticated,
                ] {
                    let mut command = KernelCommand::from_local_request_with_source(
                        "invalid-admission",
                        KernelCommandSource::RelayPeer,
                        None,
                        None,
                        &request,
                    );
                    command.caller.connection_class = Some(class);
                    command.caller.caller_id = "revoked-grant".into();
                    let error = router
                        .authorize_external_request(&command, &request)
                        .unwrap_err();
                    assert!(matches!(
                        error,
                        DaemonError::UserDomainRefused {
                            reason: crate::error::UserDomainRefusalReason::NotGranted
                        }
                    ));
                    assert_eq!(error.to_string(), "User-domain request refused");
                }
            }
            router.runtime_state.shutdown_cleanup().await.unwrap();
        });
    }

    // The origin's lease renewal is answered from the target's own record: a requester this
    // kernel does not know (or whose lease lapsed) is reported as unknown, so the origin can stop.
    #[tokio::test]
    async fn a_lease_renewal_for_an_unknown_requester_is_answered_not_renewed() {
        let app =
            crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let router = CommandRouter::with_interactive_capacity(
            std::sync::Arc::new(tokio::sync::Mutex::new(app)),
            4,
        );
        let request = LocalDaemonRequest::RenewKernelSudoRequester(
            crate::local::RenewKernelSudoRequesterRequest {},
        );
        let command = KernelCommand::from_local_request_with_source(
            "renew-1",
            KernelCommandSource::RelayClient,
            None,
            None,
            &request,
        );
        let origin = crate::local::OnBehalfOf {
            origin_kernel: "kernel-a".into(),
            origin_name: None,
            grant_id: "access-1".into(),
            harness: "codex".into(),
            assistant: false,
            person_asked: false,
            owners_consent: None,
            agent_id: None,
        };
        let answer = router
            .dispatch_remote_sudo(&command, &origin, &request)
            .await
            .unwrap();
        assert!(matches!(
            answer,
            LocalDaemonResponse::KernelSudoRequesterRenewed { renewed: false }
        ));
        router.runtime_state.shutdown_cleanup().await.unwrap();
    }

    #[test]
    fn revoked_unpaired_gateway_kernels_are_excluded_from_coverage_projection_and_predicate() {
        let entry = |id: &str,
                     name: &str,
                     machine_alias: &str,
                     via: crate::local::GatewayKernelVia,
                     status: crate::local::GatewayKernelStatus| {
            crate::local::GatewayKernel {
                name: name.into(),
                kernel_id: id.into(),
                label: name.into(),
                machine_id: format!("m-{id}"),
                machine_alias: Some(machine_alias.into()),
                status,
                last_seen_ms: 1,
                gateway_ready: true,
                via,
                protocol: Some(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION),
                update: crate::local::GatewayKernelUpdate::Current,
                approved_by: None,
            }
        };
        let gateway = vec![
            entry(
                "k-paired-ok",
                "studio",
                "studio-box",
                crate::local::GatewayKernelVia::SelfHosted,
                crate::local::GatewayKernelStatus::Online,
            ),
            entry(
                "k-paired-revoked",
                "revoked-peer",
                "revoked-machine",
                crate::local::GatewayKernelVia::SelfHosted,
                crate::local::GatewayKernelStatus::Unpaired,
            ),
            entry(
                "k-hosted-off",
                "gpu-sleep",
                "gpu-machine",
                crate::local::GatewayKernelVia::Hosted,
                crate::local::GatewayKernelStatus::Offline,
            ),
        ];

        for external_grant in [true, false] {
            let covered = covered_kernels_from_gateway(
                "k-local",
                Some("laptop"),
                external_grant,
                gateway.clone(),
            );
            let ids: Vec<&str> = covered.iter().map(|k| k.kernel_id.as_str()).collect();
            assert_eq!(
                ids,
                vec!["k-local", "k-paired-ok", "k-hosted-off"],
                "unpaired pairing must be omitted (external_grant={external_grant}): {covered:?}"
            );
        }

        // Local, active paired, and hosted kernels are covered; revoked pairing is NOT covered.
        assert!(gateway_kernels_cover_target(
            "k-local",
            Some("laptop"),
            &gateway,
            "k-local"
        ));
        assert!(gateway_kernels_cover_target(
            "k-local",
            Some("laptop"),
            &gateway,
            "studio"
        ));
        assert!(gateway_kernels_cover_target(
            "k-local",
            Some("laptop"),
            &gateway,
            "k-hosted-off"
        ));
        for target in ["k-paired-revoked", "revoked-peer", "revoked-machine"] {
            assert!(
                !gateway_kernels_cover_target("k-local", Some("laptop"), &gateway, target),
                "revoked pairing target `{target}` must not be treated as covered"
            );
        }
    }
}

#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
mod voice_settings_admission_tests {
    use super::*;
    use crate::local::{DictationCommand, DictationRequest, VoiceCommand, VoiceRequest};

    /// Rows 1142–1143: the owner-agent exception covers only the non-secret settings commands, and
    /// every Dictation/Voice request stays a human frontend request, so relay peers and any caller
    /// other than the owner's own agent keep the same refusal.
    #[test]
    fn only_voice_settings_are_open_to_the_owners_agent_and_all_stay_human_frontend() {
        let dictation = |command| LocalDaemonRequest::Dictation(DictationRequest { command });
        let voice = |command| LocalDaemonRequest::Voice(VoiceRequest { command });
        let settings = [
            dictation(DictationCommand::Status),
            dictation(DictationCommand::DownloadModel),
            dictation(DictationCommand::DownloadBetterModel { mobile_data: false }),
            dictation(DictationCommand::UseBetterModel { on: true }),
            dictation(DictationCommand::SetService {
                service: crate::local::DictationProvider::Openai,
            }),
            dictation(DictationCommand::ClearService),
            dictation(DictationCommand::SetLanguages {
                languages: vec!["es".into()],
                auto_detect: false,
            }),
            voice(VoiceCommand::Status),
            voice(VoiceCommand::DownloadModel),
            voice(VoiceCommand::SetService {
                service: crate::voice::VoiceProvider::Openai,
            }),
            voice(VoiceCommand::ClearService),
            voice(VoiceCommand::SetVoice {
                voice: Some("alloy".into()),
            }),
            voice(VoiceCommand::SetLanguage {
                language: Some("es".into()),
            }),
            voice(VoiceCommand::SetLiveVoice {
                live_voice: crate::voice_capabilities::LiveVoiceSettings {
                    mode: crate::voice_capabilities::LiveVoiceMode::Off,
                    provider: None,
                    voice: None,
                },
            }),
            voice(VoiceCommand::SetTalkLiveVoice {
                live_voice: crate::voice_capabilities::LiveVoiceSettings {
                    mode: crate::voice_capabilities::LiveVoiceMode::Off,
                    provider: None,
                    voice: None,
                },
            }),
        ];
        let person_only = [
            dictation(DictationCommand::AppendAudio {
                upload_id: "u".into(),
                offset: 0,
                pcm_base64: String::new(),
            }),
            dictation(DictationCommand::DiscardAudio {
                upload_id: "u".into(),
            }),
            dictation(DictationCommand::TranscribePartial {
                upload_id: "u".into(),
                context: None,
            }),
            dictation(DictationCommand::Transcribe {
                upload_id: "u".into(),
                context: None,
            }),
            voice(VoiceCommand::SpeakText {
                text: "hi".into(),
                raw: false,
                context: None,
            }),
            voice(VoiceCommand::SpeakAgentAnswer {
                session_id: "s".into(),
                agent_id: "a".into(),
                prompt_id: None,
            }),
            voice(VoiceCommand::ReadAudioChunk {
                utterance_id: "u".into(),
                offset: 0,
            }),
            voice(VoiceCommand::CancelSpeak { utterance_id: None }),
            voice(VoiceCommand::RecordOwnerVoice {
                upload_id: "u".into(),
            }),
            voice(VoiceCommand::DeleteOwnerVoice),
            voice(VoiceCommand::Capabilities),
            voice(VoiceCommand::BindAppProvider {
                installation_id: "i".into(),
                provider_id: "p".into(),
            }),
        ];
        for request in &settings {
            assert!(is_human_frontend_request(request), "{request:?}");
            assert!(voice_settings_open_to_agents(request), "{request:?}");
        }
        for request in &person_only {
            assert!(is_human_frontend_request(request), "{request:?}");
            assert!(!voice_settings_open_to_agents(request), "{request:?}");
        }
    }
}
