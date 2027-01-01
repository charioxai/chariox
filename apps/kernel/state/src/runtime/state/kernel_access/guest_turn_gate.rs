// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Central guest-turn request and file-fence gate (row 2823).
//!
//! When an owner's agent works on a guest's words (`!OwnerConsent::carries_owners_consent()`),
//! every `LocalDaemonRequest` passes through a default-deny allowlist (`_ => Refused`):
//! own-Room work stays, owner-only and cross-Room requests return `Refusal::GuestAsked`.

use std::path::{Component, Path, PathBuf};

use super::*;
use crate::local::api::ProviderCatalogExecutionLocation;
use crate::runtime::command::{KernelCaller, KernelCommand};
use crate::runtime::kernel_access::Refusal;
use crate::runtime::session_membership::scope::{request_session_scope, SessionMembershipScope};

pub mod mcp_tools;

/// Default-deny classification of every `LocalDaemonRequest` variant when a Room agent
/// acts on a guest's words (`_ => Refused`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuestTurnRule {
    /// Refused on a guest turn with `Refusal::GuestAsked`.
    Refused,
    /// Non-private kernel/catalog/usage metadata allowed on a guest turn
    /// (private identity/payer/other-Room fields are stripped by `response_redaction`).
    AllowedUnscoped,
    /// Allowed strictly when the request's target Room/agent/attachment/run/workspace
    /// belongs to the caller's own Room.
    OwnRoom,
    /// Allowed only under variant-specific bounds enforced in `authorize_custom_guest_request`.
    Custom,
}

/// Exhaustive match over ALL `LocalDaemonRequest` variants with NO `_ =>` catch-all.
/// Adding a new variant to `LocalDaemonRequest` must explicitly classify it here.
pub fn classify_guest_turn_request(request: &LocalDaemonRequest) -> GuestTurnRule {
    use LocalDaemonRequest as R;
    match request {
        // Allowlist-only classification: every request NOT explicitly named below is refused by
        // default (`_ => GuestTurnRule::Refused`). Every protocol variant is verified by the
        // exhaustive decision test `every_local_daemon_request_variant_is_explicitly_decided_for_guest_turns`.

        // Non-private metadata & read-only status (private identity/copies/other-Room usage are
        // stripped by `response_redaction::guest_turn_response`).
        R::GetProviderCommandCatalogs(_)
        | R::ListProviderAccountProfiles(_)
        | R::GetProviderAccountProfile(_)
        | R::GetProviderAuthStatus(_)
        | R::GetProviderUsageSnapshot(_)
        | R::SetAppAgentRule(_)
        | R::GetDaemonHealth(_)
        | R::GetAgentReleaseNotes {}
        | R::GetTerminalCommandCatalog(_)
        | R::GetUserConfigSchema(_)
        | R::GetCredentialVaultStatus(_)
        | R::GetVaultSecretStatus(_)
        | R::PreviewWorkflowSchedule(_)
        | R::Voice(crate::local::VoiceRequest {
            command: crate::local::VoiceCommand::Status,
        })
        | R::Dictation(crate::local::DictationRequest {
            command: crate::local::DictationCommand::Status,
        }) => GuestTurnRule::AllowedUnscoped,

        // Own-Room requests strictly bound to `caller_room`.
        R::UpdateMetaagentTask(_)
        | R::PauseMetaagentTask(_)
        | R::ResumeMetaagentTask(_)
        | R::AbortMetaagentTask(_)
        | R::SearchMetaagentCommands(_)
        | R::GetMetaagentTurnOverview(_)
        | R::GetMetaagentTurnBlob(_)
        | R::ListMetaagentEvents(_)
        | R::ReadMetaagentEvent(_)
        | R::AckMetaagentEvents(_)
        | R::CancelAgentTask(_)
        | R::CancelAgentWake(_)
        | R::CancelAgentWait(_)
        | R::PollRuntimeNotices(_)
        | R::StopSessionProcesses(_)
        | R::StartSessionProcessNow(_)
        | R::GetRemoteJobPolicy(_)
        | R::ReadDirectoryTree(_)
        | R::ReadFile(_)
        | R::EditFile(_)
        | R::InspectGit(_)
        | R::CaptureScreenshot(_)
        | R::StoreTransferredFile(_)
        | R::ListWorkspaceLinks(_)
        | R::ShowWorkspaceLink(_)
        | R::DetachWorkspaceLink(_)
        | R::GetWorkspaceLiveSyncStatus(_)
        | R::CreateWorkspaceLink(_)
        | R::ListWorkspaceWorktrees(_)
        | R::CreateWorkspaceWorktree(_)
        | R::DeleteWorkspaceWorktree(_)
        | R::GetWorkspaceGitOverview(_)
        | R::ListWorkspaceFiles(_)
        | R::GetWorkspaceFileContent(_)
        | R::GenerateWorkspaceCommitMessage(_)
        | R::CommitWorkspaceChanges(_)
        | R::RunAgentUtility(_)
        | R::RoomTerminal(_)
        | R::ResizeTerminal(_)
        | R::SendTerminalInput(_)
        | R::PumpTerminalOutput(_)
        | R::AppendNativeProviderOutput(_)
        | R::AppendNativeProviderOutputBatch(_)
        | R::GetRoomEnvironmentState(_)
        | R::GetRoomEnvironmentSlice(_)
        | R::GetRoomEnvironmentResourceInventory(_)
        | R::GetRoomEnvironmentTabAccessibility(_)
        | R::RoomBrowserArtifact(_)
        | R::CaptureRoomEnvironmentScreenshot(_)
        | R::ReadRoomEnvironmentScreenshotChunk(_)
        | R::GetRoomEnvironmentEvents(_)
        | R::ListRoomEnvironmentActionHistory(_)
        | R::StartRoomEnvironment(_)
        | R::StopRoomEnvironment(_)
        | R::RetryRoomEnvironment(_)
        | R::UpdateRoomEnvironmentViewport(_)
        | R::UpdateRoomEnvironmentPointer(_)
        | R::SetRoomBrowserBar(_)
        | R::RequestRoomEnvironmentInputTakeover(_)
        | R::ReleaseRoomEnvironmentInput(_)
        | R::SubmitRoomEnvironmentAction(_)
        | R::SubmitRoomEnvironmentBrowserAction(_)
        | R::ReadRoomEnvironmentClipboard(_)
        | R::CancelRoomEnvironmentAction(_)
        | R::RetryRoomSetup(_)
        | R::DismissRoomSetup(_)
        | R::LaunchProviderRun(_)
        | R::LaunchProviderRuns(_)
        | R::UpdateProviderRunSelection(_)
        | R::ListAgents(_)
        | R::GetAgentSettings(_)
        | R::GetProviderRun(_)
        | R::GetSessionState(_)
        | R::ListFinishedRoomWork(_)
        | R::GetMachineRoomResources(_)
        | R::GetPaneFeed(_)
        | R::ListSessionMembers(_)
        | R::GetSessionHistoryOutline(_)
        | R::GetSessionHistoryBlobContent(_)
        | R::GetSessionHistoryBlobContents(_)
        | R::PeekAgentTranscript(_)
        | R::ReadAgentTranscriptEntry(_)
        | R::GetPromptInputHistory(_)
        | R::SubmitPrompt(_)
        | R::SubmitPrompts(_)
        | R::CompletePrompt(_)
        | R::CancelActivePrompt(_)
        | R::SteerQueuedPrompt(_)
        | R::SteerActivePrompt(_)
        | R::CancelQueuedPrompt(_)
        | R::UpdateQueuedPrompt(_)
        | R::UpdateAgentProfile(_)
        | R::UpdateAgentProfileAtTurnEnd(_)
        | R::UpdateAgentSubstitutes(_)
        | R::GetAgentDeadline(_)
        | R::ListDescendants(_)
        | R::AliasAgent(_)
        | R::HideAgent(_)
        | R::HideSubAgents(_)
        | R::DestroyAgent(_)
        | R::DeleteFinishedAgents(_)
        | R::AcknowledgeAgentOutputSeen(_)
        | R::UndoTurn(_)
        | R::ForkAgent(_)
        | R::AttachToSession(_)
        | R::AttachSessionView(_)
        | R::DetachFromSession(_)
        | R::NativeProviderServer(_)
        | R::AliasSession(_)
        | R::GetAgentUsageSnapshot(_)
        | R::GetSessionUsage(_)
        | R::CreateWorkflow(_)
        | R::CreateAgentWorkflow(_)
        | R::ValidateWorkflowCode(_)
        | R::ApplyWorkflowCode(_)
        | R::ApplyWorkflowCodeArtifact(_)
        | R::RunWorkflowCode(_)
        | R::RunWorkflowCodeArtifact(_)
        | R::CreateWorkflowCodeArtifact(_)
        | R::UpdateWorkflowCodeArtifact(_)
        | R::BindWorkflowCodeSource(_)
        | R::RebuildWorkflowCodeSource(_)
        | R::UpdateWorkflowCodeSourceFromWorkflow(_)
        | R::GetWorkflowCodeArtifact(_)
        | R::ListWorkflowCodeArtifacts(_)
        | R::DeleteWorkflowCodeArtifact(_)
        | R::ExportWorkflowCodeArtifact(_)
        | R::ImportWorkflowCodeArtifact(_)
        | R::ExportWorkflowCodePackage(_)
        | R::ImportWorkflowCodePackage(_)
        | R::ExportWorkflowCodeSource(_)
        | R::ApplyWorkflowDesignOp(_)
        | R::AliasWorkflow(_)
        | R::SetWorkflowResponsible(_)
        | R::ClearWorkflowRunAttention(_)
        | R::ListWorkflows(_)
        | R::ResolveWorkflow(_)
        | R::CreateWorkflowEndpoint(_)
        | R::AliasWorkflowEndpoint(_)
        | R::BindWorkflowEndpoint(_)
        | R::AddWorkflowNode(_)
        | R::RemoveWorkflowNode(_)
        | R::UpdateWorkflowNodeInstructions(_)
        | R::SetWorkflowNodeCanCompleteRun(_)
        | R::SetWorkflowNodeCanEmitIntermediateOutput(_)
        | R::SetWorkflowNodeWaitForAllInputs(_)
        | R::SetWorkflowNodeIntermediateOutputSchema(_)
        | R::SetWorkflowNodeMaxTurns(_)
        | R::AddWorkflowEdge(_)
        | R::RemoveWorkflowEdge(_)
        | R::UpdateWorkflowCanvasLayout(_)
        | R::InvokeWorkflowEndpoint(_)
        | R::WorkflowGate(_)
        | R::ListWorkflowRuns(_)
        | R::GetWorkflowRun(_)
        | R::CancelWorkflowRun(_)
        | R::ControlRoomWorkflowRuns(_)
        | R::PauseWorkflowRun(_)
        | R::ResumeWorkflowRun(_)
        | R::CreateWorkflowWatchdog(_)
        | R::ListWorkflowWatchdogs(_)
        | R::SetWorkflowWatchdogEnabled(_)
        | R::RemoveWorkflowWatchdog(_)
        | R::CreateWorkflowSchedule(_)
        | R::ListWorkflowSchedules(_)
        | R::SetWorkflowScheduleEnabled(_)
        | R::RemoveWorkflowSchedule(_)
        | R::SetWorkflowFlushContext(_)
        | R::SetWorkflowRunOutputSchema(_)
        | R::ListWorkflowPromptQueues(_)
        | R::CreateWorkflowPromptQueue(_)
        | R::UpdateWorkflowPromptQueue(_)
        | R::RemoveWorkflowPromptQueue(_)
        | R::ListQueuedWorkflowPrompts(_)
        | R::UpdateQueuedWorkflowPrompt(_)
        | R::RemoveQueuedWorkflowPrompt(_)
        | R::ClearWorkflowPromptQueue(_)
        | R::ValidateWorkflowHandoff(_)
        | R::AckWorkflowTurn(_)
        | R::ListWorkflowRegistry(_)
        | R::GetWorkflowRegistryEntry(_)
        | R::LoadWorkflowRegistryEntry(_)
        | R::RunWorkflowRegistryEntry(_) => GuestTurnRule::OwnRoom,

        // Requests requiring additional per-variant bounds in `authorize_custom_guest_request`.
        R::RunCommand(_)
        | R::HeartbeatAttachments(_)
        | R::SubscribeEvents(_)
        | R::UnsubscribeEvents(_)
        | R::GetEventSubscription(_)
        | R::ListEvents(_)
        | R::WaitEvents(_)
        | R::AckEvents(_)
        | R::AttachWorkspaceLink(_)
        | R::StatKernelFile(_)
        | R::ListKernelDirectory(_)
        | R::ReadKernelFile(_)
        | R::WriteKernelFile(_)
        | R::TrashKernelFiles(_)
        | R::RestoreKernelTrash(_)
        | R::WatchKernelResources(_)
        | R::ResolveSession(_)
        | R::UpdateAgentConfig(_)
        | R::SetAgentParent(_)
        | R::SetAgentDeadline(_)
        | R::QueryRecall(_)
        | R::SearchRecall(_)
        | R::SemanticSearchRecall(_)
        | R::GetProviderCatalog(_)
        | R::GetClientCatalogRevisions(_)
        | R::GetClientCatalogSnapshot(_)
        | R::SetUsageAlert(_)
        | R::SkillsV2(_)
        | R::ListAppInstallations(_)
        | R::ListAppAutomations(_)
        | R::InspectAppView(_)
        | R::SetAppViewPanel(_)
        | R::CallUserAppView(_)
        | R::Call(_)
        | R::GrantAgentExtension(_)
        | R::RevokeAgentExtension(_)
        | R::RespondToInteraction(_)
        | R::RequestNativeProviderTurnInteraction(_)
        | R::CaptureVisibleRegion(_)
        | R::GetProjectEnvironment(_)
        | R::CheckProjectEnvironment(_)
        | R::GetEnvironmentOperation(_)
        | R::SpawnAgent(_)
        | R::SpawnAgents(_)
        | R::MachineAcquisition(_)
        | R::ControlPlane(_)
        | R::Watcher(_)
        | R::LockCredentialVault(_) => GuestTurnRule::Custom,

        // Default-deny: everything not explicitly allowed above is refused on a guest turn.
        _ => GuestTurnRule::Refused,
    }
}

pub fn guest_turn_refusal() -> DaemonError {
    Refusal::GuestAsked.error()
}

impl KernelRuntimeState {
    /// Whether `agent_id` is actively working on a guest's words (a guest wrote in its turn, or
    /// it answers a visitor). Collaborator-owned agents on non-guest turns keep their own existing
    /// collaborator checks and never hold the kernel owner's rights (`acts_in_the_owners_place ==
    /// false`).
    pub(crate) fn agent_is_in_guest_turn(&self, agent_id: &str) -> bool {
        let Ok(agent) = self.owned.agent_store.get_agent(agent_id) else {
            return false;
        };
        let Ok(session) = self.owned.session_store.get_session(agent.session_id()) else {
            return false;
        };
        agent.answers_visitor()
            || (self.acts_for_kernel_owner(agent.owner_user_id())
                && self.a_guest_wrote_in_the_turn(&session, agent.id()))
    }

    /// Returns `Some(room_id)` when `command` is an agent command acting on a guest's words (so
    /// response redaction enforces the guest-turn response allowlist and strips private/cross-Room
    /// fields). Preserves owner-started background work (`OwnerAgentAutonomous`) and leaves
    /// non-guest collaborator Rooms to their own collaborator checks.
    pub fn command_guest_room_scope(&self, command: &KernelCommand) -> Option<String> {
        if !command.is_from_an_agent() {
            return None;
        }
        if self.owner_consent(command).carries_owners_consent() {
            return None;
        }
        if command.caller.background_work.is_some() || command.forwarded_for_agent.is_some() {
            return Some(
                self.guest_caller_agent_and_room(&command.caller)
                    .map(|(_, room)| room)
                    .unwrap_or_default(),
            );
        }
        let (agent_id, room) = self
            .guest_caller_agent_and_room(&command.caller)
            .or_else(|| {
                let id = command.agent_id.as_deref()?;
                let room = self.reach_agent_session_id(id)?;
                Some((id.to_owned(), room))
            })?;
        self.agent_is_in_guest_turn(&agent_id).then_some(room)
    }

    /// Central gate for reach callers (`reach:<run>` / `reach:job:<exec>`), local or gateway.
    /// Owner turns and autonomous owner work pass straight through.
    pub fn authorize_guest_turn_reach_request(
        &self,
        id: &str,
        request: &LocalDaemonRequest,
        gateway: bool,
    ) -> Result<(), DaemonError> {
        self.authorize_guest_turn_reach_request_for_work(id, None, request, gateway)
    }

    pub fn authorize_guest_turn_reach_request_for_work(
        &self,
        id: &str,
        work: Option<&str>,
        request: &LocalDaemonRequest,
        gateway: bool,
    ) -> Result<(), DaemonError> {
        if !id.starts_with(super::reach::REACH_PREFIX) {
            return Ok(());
        }
        if self
            .consent_of_reach_for_work(id, work)
            .carries_owners_consent()
        {
            return Ok(());
        }
        let is_job = work.is_some()
            || id
                .strip_prefix(super::reach::REACH_PREFIX)
                .is_some_and(|rest| rest.starts_with(super::reach::JOB_REACH_PREFIX));
        if !is_job {
            if let Some(reach) = self.reach_for_id(id) {
                let owner_agent = self
                    .owned
                    .agent_store
                    .get_agent(&reach.agent_id)
                    .ok()
                    .is_some_and(|agent| self.acts_for_kernel_owner(agent.owner_user_id()));
                if !owner_agent && !self.agent_is_in_guest_turn(&reach.agent_id) {
                    return Ok(());
                }
            }
        }
        if gateway {
            return Err(guest_turn_refusal());
        }
        let reach = self.reach_for_id(id).ok_or_else(guest_turn_refusal)?;
        let caller_room = self
            .reach_agent_session_id(&reach.agent_id)
            .ok_or_else(guest_turn_refusal)?;
        self.authorize_guest_turn_local_request(Some(id), &reach.agent_id, &caller_room, request)
    }

    /// Central gate for background work (jobs / watched processes) started on a guest's words.
    pub fn authorize_guest_turn_work_request(
        &self,
        caller: &KernelCaller,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        if !self.is_background_work_for_a_guest(caller) {
            return Ok(());
        }
        let (agent_id, caller_room) = self
            .guest_caller_agent_and_room(caller)
            .ok_or_else(guest_turn_refusal)?;
        let sub_id = caller
            .caller_id
            .starts_with(super::reach::REACH_PREFIX)
            .then_some(caller.caller_id.as_str());
        self.authorize_guest_turn_local_request(sub_id, &agent_id, &caller_room, request)
    }

    /// Defense-in-depth gate for any `KernelAgent` command entering the router on a guest turn.
    pub fn authorize_guest_turn_command(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        if command.caller.connection_class != Some(KernelConnectionClass::KernelAgent) {
            return Ok(());
        }
        let identifies_agent = command
            .caller
            .caller_id
            .starts_with(super::reach::REACH_PREFIX)
            || command.caller.metaagent_id.is_some()
            || command.caller.background_work.is_some()
            || command.forwarded_for_agent.is_some()
            || command.agent_id.is_some();
        if !identifies_agent {
            return Ok(());
        }
        if self.owner_consent(command).carries_owners_consent() {
            return Ok(());
        }
        // Forwarded peer requests are gated by `authorize_on_behalf_of_request`.
        if command.forwarded_for_agent.is_some() {
            return Ok(());
        }
        let Some((agent_id, caller_room)) = self
            .guest_caller_agent_and_room(&command.caller)
            .or_else(|| {
                let id = command.agent_id.as_deref()?;
                let room = self.reach_agent_session_id(id)?;
                Some((id.to_owned(), room))
            })
        else {
            if command
                .caller
                .caller_id
                .starts_with(super::reach::REACH_PREFIX)
                || command.caller.background_work.is_some()
            {
                return Err(guest_turn_refusal());
            }
            // Synthetic stranger caller with no local agent/reach record: let the normal
            // owner-only gate refuse it as a stranger (`OWNER_ONLY`) rather than as a guest turn.
            return Ok(());
        };
        if command.caller.background_work.is_none() {
            let owner_agent = self
                .owned
                .agent_store
                .get_agent(&agent_id)
                .ok()
                .is_some_and(|agent| self.acts_for_kernel_owner(agent.owner_user_id()));
            if !owner_agent && !self.agent_is_in_guest_turn(&agent_id) {
                return Ok(());
            }
        }
        let sub_id = command
            .caller
            .caller_id
            .starts_with(super::reach::REACH_PREFIX)
            .then_some(command.caller.caller_id.as_str());
        self.authorize_guest_turn_local_request(sub_id, &agent_id, &caller_room, request)
    }

    pub fn guest_caller_agent_and_room(&self, caller: &KernelCaller) -> Option<(String, String)> {
        if let Some(reach) = self.reach_for_id(&caller.caller_id) {
            let room = self.reach_agent_session_id(&reach.agent_id)?;
            return Some((reach.agent_id, room));
        }
        if let Some(agent_id) = caller.metaagent_id.as_deref() {
            let room = self.reach_agent_session_id(agent_id)?;
            return Some((agent_id.to_owned(), room));
        }
        if let Some(work) = caller.background_work.as_deref() {
            if let Some(job) = self.running_job(work) {
                let agent = self.job_room_agent(&job.session_id)?;
                return Some((agent, job.session_id));
            }
        }
        None
    }

    fn authorize_guest_turn_local_request(
        &self,
        subscription_id: Option<&str>,
        caller_agent_id: &str,
        caller_room: &str,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        match classify_guest_turn_request(request) {
            GuestTurnRule::Refused => Err(guest_turn_refusal()),
            GuestTurnRule::AllowedUnscoped => Ok(()),
            GuestTurnRule::OwnRoom => self.authorize_own_room_request(caller_room, request),
            GuestTurnRule::Custom => self.authorize_custom_guest_request(
                subscription_id,
                caller_agent_id,
                caller_room,
                request,
            ),
        }
    }

    fn authorize_own_room_request(
        &self,
        caller_room: &str,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        // Explicit target checks for variants whose primary key is workspace_id, provider_run_id,
        // or attachment_id.
        match request {
            LocalDaemonRequest::ListWorkspaceWorktrees(r) => {
                return self.ensure_workspace_of_room(caller_room, &r.workspace_id);
            }
            LocalDaemonRequest::CreateWorkspaceWorktree(r) => {
                return self.ensure_workspace_of_room(caller_room, &r.workspace_id);
            }
            LocalDaemonRequest::DeleteWorkspaceWorktree(r) => {
                return self.ensure_workspace_of_room(caller_room, &r.workspace_id);
            }
            LocalDaemonRequest::GetWorkspaceGitOverview(r) => {
                return self.ensure_workspace_of_room(caller_room, &r.workspace_id);
            }
            LocalDaemonRequest::ListWorkspaceFiles(r) => {
                return self.ensure_workspace_of_room(caller_room, &r.workspace_id);
            }
            LocalDaemonRequest::GetWorkspaceFileContent(r) => {
                return self.ensure_workspace_of_room(caller_room, &r.workspace_id);
            }
            LocalDaemonRequest::GenerateWorkspaceCommitMessage(r) => {
                if r.session_id != caller_room {
                    return Err(guest_turn_refusal());
                }
                return self.ensure_workspace_of_room(caller_room, &r.workspace_id);
            }
            LocalDaemonRequest::CommitWorkspaceChanges(r) => {
                return self.ensure_workspace_of_room(caller_room, &r.workspace_id);
            }
            LocalDaemonRequest::GetProviderRun(r) => {
                let run = self
                    .owned
                    .provider_store
                    .get_run(&r.provider_run_id)
                    .map_err(|_| guest_turn_refusal())?;
                return if run.session_id() == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::DetachFromSession(r) => {
                let session = self
                    .owned
                    .attachment_store
                    .get_attachment(&r.attachment_id)
                    .map_err(|_| guest_turn_refusal())?;
                return if session.session_id() == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::GetRemoteJobPolicy(r) => {
                if r.session_id != caller_room || r.project {
                    return Err(guest_turn_refusal());
                }
                return Ok(());
            }
            LocalDaemonRequest::SearchMetaagentCommands(r) => {
                return if r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::GetMetaagentTurnOverview(r) => {
                return if r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::GetMetaagentTurnBlob(r) => {
                return if r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::ListMetaagentEvents(r) => {
                return if r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::ReadMetaagentEvent(r) => {
                return if r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::AckMetaagentEvents(r) => {
                return if r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::RunAgentUtility(r) => {
                return if r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::UndoTurn(r) => {
                return if r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::ForkAgent(r) => {
                return if r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::ApplyWorkflowCodeArtifact(r) => {
                return if r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::RunWorkflowCodeArtifact(r) => {
                return if r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::BindWorkflowCodeSource(r) => {
                return if r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::RebuildWorkflowCodeSource(r) => {
                return if r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::UpdateWorkflowCodeSourceFromWorkflow(r) => {
                return if r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::ListWorkflowRegistry(r) => {
                return if r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::GetWorkflowRegistryEntry(r) => {
                return if r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::LoadWorkflowRegistryEntry(r) => {
                return if r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            LocalDaemonRequest::RunWorkflowRegistryEntry(r) => {
                return if r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                };
            }
            _ => {}
        }
        match request_session_scope(request) {
            Some(SessionMembershipScope::SessionId(session_id)) if session_id == caller_room => {
                Ok(())
            }
            Some(SessionMembershipScope::SessionIds(session_ids))
                if !session_ids.is_empty() && session_ids.iter().all(|id| id == caller_room) =>
            {
                Ok(())
            }
            Some(SessionMembershipScope::AttachmentId(attachment_id)) => {
                let attachment = self
                    .owned
                    .attachment_store
                    .get_attachment(&attachment_id)
                    .map_err(|_| guest_turn_refusal())?;
                if attachment.session_id() == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                }
            }
            _ => Err(guest_turn_refusal()),
        }
    }

    fn ensure_workspace_of_room(
        &self,
        caller_room: &str,
        workspace_id: &str,
    ) -> Result<(), DaemonError> {
        let session = self
            .owned
            .session_store
            .get_session(caller_room)
            .map_err(|_| guest_turn_refusal())?;
        if session.workspace_id() == workspace_id
            || session.worktree_id() == workspace_id
            || session
                .worktree_assignments()
                .iter()
                .any(|a| a.worktree_id() == workspace_id)
            || session.workspace_links().iter().any(|link| {
                link.attachments()
                    .iter()
                    .any(|att| att.repo_root() == workspace_id)
            })
        {
            Ok(())
        } else {
            Err(guest_turn_refusal())
        }
    }

    fn authorize_custom_guest_request(
        &self,
        subscription_id: Option<&str>,
        caller_agent_id: &str,
        caller_room: &str,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        let daemon_id = self.owned.config_projection.snapshot().daemon_id;
        match request {
            // Family 1: RunCommand strictly inside own Room (never Kernel)
            LocalDaemonRequest::RunCommand(r) => match &r.target {
                CommandTarget::RoomWorkspace { session_id }
                | CommandTarget::AgentSlice { session_id, .. }
                    if session_id == caller_room =>
                {
                    Ok(())
                }
                _ => Err(guest_turn_refusal()),
            },

            // Point 4: HeartbeatAttachments strictly for attachments in own Room
            LocalDaemonRequest::HeartbeatAttachments(r) => {
                if r.attachments.is_empty() {
                    return Err(guest_turn_refusal());
                }
                for att in &r.attachments {
                    if att.session_id != caller_room {
                        return Err(guest_turn_refusal());
                    }
                    let stored = self
                        .owned
                        .attachment_store
                        .get_attachment(&att.attachment_id)
                        .map_err(|_| guest_turn_refusal())?;
                    if stored.session_id() != caller_room {
                        return Err(guest_turn_refusal());
                    }
                }
                Ok(())
            }

            // Point 5: Own-agent, own-Room event subscriptions only
            LocalDaemonRequest::SubscribeEvents(r) => {
                if !r.sources.is_empty() || r.like.is_some() || r.targets.is_empty() {
                    return Err(guest_turn_refusal());
                }
                if r.targets
                    .iter()
                    .all(|t| t.kernel == daemon_id && t.session_id == caller_room)
                {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                }
            }
            LocalDaemonRequest::UnsubscribeEvents(r) => {
                if !r.sources.is_empty() {
                    return Err(guest_turn_refusal());
                }
                if !r
                    .targets
                    .iter()
                    .all(|t| t.kernel == daemon_id && t.session_id == caller_room)
                {
                    return Err(guest_turn_refusal());
                }
                self.ensure_subscription_confined_to_room(subscription_id, &daemon_id, caller_room)
            }
            LocalDaemonRequest::GetEventSubscription(_)
            | LocalDaemonRequest::ListEvents(_)
            | LocalDaemonRequest::WaitEvents(_)
            | LocalDaemonRequest::AckEvents(_) => {
                self.ensure_subscription_confined_to_room(subscription_id, &daemon_id, caller_room)
            }

            // Point 10: AttachWorkspaceLink only when repo_root is inside own Room's existing fence
            LocalDaemonRequest::AttachWorkspaceLink(r) => {
                if r.session_id != caller_room {
                    return Err(guest_turn_refusal());
                }
                if let Some(repo_root) = r.repo_root.as_deref() {
                    self.authorize_guest_file_path(caller_room, Some(caller_agent_id), repo_root)?;
                }
                Ok(())
            }

            // Point 15: Local kernel file primitives strictly inside Room file fence
            LocalDaemonRequest::StatKernelFile(r) => {
                self.authorize_guest_file_path(caller_room, Some(caller_agent_id), &r.path)
            }
            LocalDaemonRequest::ListKernelDirectory(r) => {
                self.authorize_guest_file_path(caller_room, Some(caller_agent_id), &r.path)
            }
            LocalDaemonRequest::ReadKernelFile(r) => {
                self.authorize_guest_file_path(caller_room, Some(caller_agent_id), &r.path)
            }
            LocalDaemonRequest::WriteKernelFile(r) => {
                self.authorize_guest_file_path(caller_room, Some(caller_agent_id), &r.path)
            }
            LocalDaemonRequest::TrashKernelFiles(r) => {
                if r.paths.is_empty() {
                    return Err(guest_turn_refusal());
                }
                for path in &r.paths {
                    self.authorize_guest_file_path(caller_room, Some(caller_agent_id), path)?;
                }
                Ok(())
            }
            LocalDaemonRequest::RestoreKernelTrash(r) => {
                if r.items.is_empty() {
                    return Err(guest_turn_refusal());
                }
                for item in &r.items {
                    self.authorize_guest_file_path(caller_room, Some(caller_agent_id), &item.path)?;
                }
                Ok(())
            }
            LocalDaemonRequest::WatchKernelResources(r) => {
                if r.watches.is_empty() {
                    return Err(guest_turn_refusal());
                }
                for watch in &r.watches {
                    match watch.resource.as_str() {
                        "files" | "file" | "directory" => {
                            let path = watch
                                .params
                                .get("path")
                                .and_then(serde_json::Value::as_str)
                                .ok_or_else(guest_turn_refusal)?;
                            self.authorize_guest_file_path(
                                caller_room,
                                Some(caller_agent_id),
                                path,
                            )?;
                        }
                        _ => {
                            let session = watch
                                .params
                                .get("session_id")
                                .and_then(serde_json::Value::as_str);
                            if session != Some(caller_room) {
                                return Err(guest_turn_refusal());
                            }
                        }
                    }
                }
                Ok(())
            }

            // Point 6: ResolveSession only answers the caller's own Room, never leaks others
            LocalDaemonRequest::ResolveSession(r) => {
                let resolved = self
                    .owned
                    .session_projection
                    .resolve_session_ref(&r.session_ref, r.workspace_id.as_deref())
                    .or_else(|| {
                        let own = self.owned.session_store.get_session(caller_room).ok()?;
                        let needle = r.session_ref.trim();
                        let matches_ref = own.id() == needle
                            || own.alias().is_some_and(|a| a == needle)
                            || (needle.len() >= 4 && own.id().starts_with(needle));
                        let matches_ws = r
                            .workspace_id
                            .as_deref()
                            .is_none_or(|ws| own.workspace_id() == ws);
                        (matches_ref && matches_ws).then_some(own)
                    })
                    .ok_or_else(guest_turn_refusal)?;
                if resolved.id() == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                }
            }

            // Point 13: UpdateAgentConfig never widens permission, mode, context limit, or folder fence
            LocalDaemonRequest::UpdateAgentConfig(r) => {
                self.authorize_guest_update_agent_config(caller_agent_id, caller_room, r)
            }

            // Point 13: SetAgentParent never moves under a less-restricted parent or clears a parent
            LocalDaemonRequest::SetAgentParent(r) => {
                self.authorize_guest_set_agent_parent(caller_room, r)
            }

            // Point 13: SetAgentDeadline never extends or clears an existing deadline
            LocalDaemonRequest::SetAgentDeadline(r) => {
                if r.session_id != caller_room {
                    return Err(guest_turn_refusal());
                }
                let existing = self
                    .owned
                    .durable_state_store
                    .agent_deadline(&r.session_id, &r.agent_id)
                    .map_err(|_| guest_turn_refusal())?;
                if let Some(current) = existing {
                    match r.deadline_ms {
                        None => return Err(guest_turn_refusal()),
                        Some(new_ms) if new_ms > current.deadline_ms => {
                            return Err(guest_turn_refusal());
                        }
                        Some(_) => {}
                    }
                }
                Ok(())
            }

            // Point 13: GrantAgentExtension / RevokeAgentExtension (own Room, non-App, caller already holds)
            LocalDaemonRequest::GrantAgentExtension(r) => {
                if r.kind == ExtensionKind::App {
                    return Err(guest_turn_refusal());
                }
                let caller = self
                    .owned
                    .agent_store
                    .get_agent(caller_agent_id)
                    .map_err(|_| guest_turn_refusal())?;
                let target = self
                    .owned
                    .agent_store
                    .get_agent_by_ref(&r.agent_ref)
                    .map_err(|_| guest_turn_refusal())?;
                if target.session_id() != caller_room
                    || target.parent_agent_id() != Some(caller_agent_id)
                {
                    return Err(guest_turn_refusal());
                }
                if !caller.has_extension_grant(r.kind.clone().into(), &r.name) {
                    return Err(guest_turn_refusal());
                }
                Ok(())
            }
            LocalDaemonRequest::RevokeAgentExtension(r) => {
                if r.kind == ExtensionKind::App {
                    return Err(guest_turn_refusal());
                }
                let target = self
                    .owned
                    .agent_store
                    .get_agent_by_ref(&r.agent_ref)
                    .map_err(|_| guest_turn_refusal())?;
                if target.session_id() != caller_room {
                    return Err(guest_turn_refusal());
                }
                Ok(())
            }

            // Own-Room recall only (None or another Room refused)
            LocalDaemonRequest::QueryRecall(r) => {
                if r.session_id.as_deref() == Some(caller_room) {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                }
            }
            LocalDaemonRequest::SearchRecall(r) => {
                if r.session_id.as_deref() == Some(caller_room) {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                }
            }
            LocalDaemonRequest::SemanticSearchRecall(r) => {
                if r.session_id.as_deref() == Some(caller_room) {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                }
            }

            // Point 1: Catalog requests strictly Local
            LocalDaemonRequest::GetProviderCatalog(r) => {
                if matches!(
                    r.execution_location,
                    ProviderCatalogExecutionLocation::Local
                ) {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                }
            }
            LocalDaemonRequest::GetClientCatalogRevisions(r) => {
                if matches!(
                    r.execution_location,
                    ProviderCatalogExecutionLocation::Local
                ) {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                }
            }
            LocalDaemonRequest::GetClientCatalogSnapshot(r) => {
                if matches!(
                    r.scope.execution_location,
                    ProviderCatalogExecutionLocation::Local
                ) {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                }
            }
            LocalDaemonRequest::SetUsageAlert(r) => match &r.target {
                UsageAlertTarget::Agent { session_id, .. } if session_id == caller_room => Ok(()),
                _ => Err(guest_turn_refusal()),
            },

            // Family 4: SkillsV2 strictly own-Room loads/list/load/submit/native
            LocalDaemonRequest::SkillsV2(r) => match r {
                crate::skill::v2::SkillsV2Request::Loads { session_id, .. }
                | crate::skill::v2::SkillsV2Request::List { session_id, .. }
                | crate::skill::v2::SkillsV2Request::Load { session_id, .. }
                | crate::skill::v2::SkillsV2Request::Submit { session_id, .. }
                    if session_id == caller_room =>
                {
                    Ok(())
                }
                crate::skill::v2::SkillsV2Request::NativeInventory { agent_id, .. }
                | crate::skill::v2::SkillsV2Request::NativeDetails {
                    agent_id: Some(agent_id),
                    ..
                } if self.reach_agent_session_id(agent_id).as_deref() == Some(caller_room) => {
                    Ok(())
                }
                _ => Err(guest_turn_refusal()),
            },

            // Family 4: Granted Apps in own Room
            LocalDaemonRequest::ListAppInstallations(r) => {
                if r.session_id.as_deref() == Some(caller_room) {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                }
            }
            LocalDaemonRequest::ListAppAutomations(r) => {
                if r.session_id.as_deref() == Some(caller_room) {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                }
            }
            LocalDaemonRequest::InspectAppView(r) => {
                if !r.session_id.is_empty() && r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                }
            }
            LocalDaemonRequest::SetAppViewPanel(r) => {
                if !r.session_id.is_empty() && r.session_id == caller_room {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                }
            }
            LocalDaemonRequest::Call(r)
                if matches!(
                    r.command,
                    crate::local::CallCommand::Delete { .. }
                        | crate::local::CallCommand::Read { .. }
                ) =>
            {
                // Rows 1802 / 1936 / 1967: Call::Delete and Call::Read enforce their own
                // turn-origin checks with their specific refusal messages.
                Ok(())
            }
            LocalDaemonRequest::CallUserAppView(_) => {
                // Row 2852: owner's Assistant enters `door()` which itself enforces guest consent.
                let agent = self
                    .owned
                    .agent_store
                    .get_agent(caller_agent_id)
                    .map_err(|_| guest_turn_refusal())?;
                if self.is_owner_assistant_agent(&agent) {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                }
            }

            // Family 5: CaptureVisibleRegion strictly own Room
            LocalDaemonRequest::CaptureVisibleRegion(r) => match &r.surface {
                ScreenshotSurface::Room { session_id, .. } if session_id == caller_room => Ok(()),
                _ => Err(guest_turn_refusal()),
            },

            // Watchers outlive the turn and run with the Room owner's rights, so creating,
            // changing, dry-running, activating, pausing, checking, renaming, or removing a
            // watcher is refused on a guest turn; viewing the Room's own watchers stays allowed
            // (`WatcherRequest::List` is filtered to `caller_room` in response redaction).
            LocalDaemonRequest::Watcher(r) => match r {
                crate::local::WatcherRequest::List {} => Ok(()),
                crate::local::WatcherRequest::Create { .. }
                | crate::local::WatcherRequest::Update { .. }
                | crate::local::WatcherRequest::DryRun { .. }
                | crate::local::WatcherRequest::Activate { .. }
                | crate::local::WatcherRequest::Pause { .. }
                | crate::local::WatcherRequest::CheckNow { .. }
                | crate::local::WatcherRequest::Rename { .. }
                | crate::local::WatcherRequest::Remove { .. } => Err(guest_turn_refusal()),
            },

            // Point 7: Read-only own-Project environment (no secret values, no agent check)
            LocalDaemonRequest::GetProjectEnvironment(r) => {
                let session = self
                    .owned
                    .session_store
                    .get_session(caller_room)
                    .map_err(|_| guest_turn_refusal())?;
                if session.project_id() != r.project_id {
                    return Err(guest_turn_refusal());
                }
                if let Some(checkout_path) = r.checkout_path.as_deref() {
                    self.authorize_guest_file_path(
                        caller_room,
                        Some(caller_agent_id),
                        checkout_path,
                    )?;
                }
                Ok(())
            }
            LocalDaemonRequest::CheckProjectEnvironment(r) => {
                let session = self
                    .owned
                    .session_store
                    .get_session(caller_room)
                    .map_err(|_| guest_turn_refusal())?;
                if session.project_id() != r.project_id || r.with_agent {
                    return Err(guest_turn_refusal());
                }
                Ok(())
            }
            LocalDaemonRequest::GetEnvironmentOperation(r) => {
                let session = self
                    .owned
                    .session_store
                    .get_session(caller_room)
                    .map_err(|_| guest_turn_refusal())?;
                let op = self
                    .environment_operation(&r.operation_id)
                    .map_err(|_| guest_turn_refusal())?
                    .ok_or_else(guest_turn_refusal)?;
                if op.project_id == session.project_id() {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                }
            }

            // SpawnAgent / SpawnAgents: own Room only, local kernel only, no slice binding,
            // worktree inside Room fence, and never widens caller's mode/permission/context cap.
            LocalDaemonRequest::SpawnAgent(r) => {
                if r.session_id != caller_room {
                    return Err(guest_turn_refusal());
                }
                self.authorize_guest_spawn_item(
                    caller_agent_id,
                    caller_room,
                    &daemon_id,
                    r.kernel_ref.as_deref(),
                    r.slice_ref.as_deref(),
                    r.worktree_id.as_deref(),
                    r.execution_mode,
                    r.permission_level,
                    r.max_context_tokens,
                )
            }
            LocalDaemonRequest::SpawnAgents(r) => {
                if r.session_id != caller_room {
                    return Err(guest_turn_refusal());
                }
                for item in &r.agents {
                    self.authorize_guest_spawn_item(
                        caller_agent_id,
                        caller_room,
                        &daemon_id,
                        item.kernel_ref.as_deref(),
                        item.slice_ref.as_deref(),
                        item.worktree_id.as_deref(),
                        item.execution_mode,
                        item.permission_level,
                        item.max_context_tokens,
                    )?;
                }
                Ok(())
            }

            // Points 3 & 12: Renting a machine (existing owner card #1) & Room-scoped status/release
            LocalDaemonRequest::MachineAcquisition(r) => match r {
                MachineAcquisitionRequest::Options { .. }
                | MachineAcquisitionRequest::Acquire { .. }
                | MachineAcquisitionRequest::Limits {}
                | MachineAcquisitionRequest::Status {
                    allocation_ref: None,
                    ..
                } => Ok(()),
                MachineAcquisitionRequest::Status {
                    allocation_ref: Some(alloc),
                    ..
                }
                | MachineAcquisitionRequest::Release {
                    allocation_ref: alloc,
                } if self.allocation_belongs_to_room(alloc, caller_room) => Ok(()),
                _ => Err(guest_turn_refusal()),
            },
            LocalDaemonRequest::ControlPlane(r) => match r {
                ControlPlaneRequest::Capabilities {}
                | ControlPlaneRequest::Acquire { .. }
                | ControlPlaneRequest::List {}
                | ControlPlaneRequest::Limits {} => Ok(()),
                ControlPlaneRequest::Get { allocation_ref }
                | ControlPlaneRequest::Release { allocation_ref, .. }
                | ControlPlaneRequest::Start { allocation_ref, .. }
                | ControlPlaneRequest::Stop { allocation_ref, .. }
                | ControlPlaneRequest::StartSavedState { allocation_ref, .. }
                | ControlPlaneRequest::DeleteSavedState { allocation_ref, .. }
                | ControlPlaneRequest::JobStarted { allocation_ref, .. }
                    if self.allocation_belongs_to_room(allocation_ref, caller_room) =>
                {
                    Ok(())
                }
                ControlPlaneRequest::AcquireJob { job_ref, .. }
                | ControlPlaneRequest::GetJob { job_ref }
                | ControlPlaneRequest::CancelJob { job_ref }
                    if self.job_belongs_to_room(job_ref, caller_room) =>
                {
                    Ok(())
                }
                _ => Err(guest_turn_refusal()),
            },

            // Row 2773: protective Vault lock stays open for the owner's Assistant only
            LocalDaemonRequest::LockCredentialVault(_) => {
                let agent = self
                    .owned
                    .agent_store
                    .get_agent(caller_agent_id)
                    .map_err(|_| guest_turn_refusal())?;
                if self.is_owner_assistant_agent(&agent) {
                    Ok(())
                } else {
                    Err(guest_turn_refusal())
                }
            }

            _ => Err(guest_turn_refusal()),
        }
    }

    fn ensure_subscription_confined_to_room(
        &self,
        subscription_id: Option<&str>,
        daemon_id: &str,
        caller_room: &str,
    ) -> Result<(), DaemonError> {
        let Some(sub_id) = subscription_id else {
            return Err(guest_turn_refusal());
        };
        let Some(part) = self
            .outside_store()
            .outside_part(sub_id)
            .map_err(|_| guest_turn_refusal())?
        else {
            return Ok(());
        };
        if !part
            .targets
            .iter()
            .all(|t| t.kernel == daemon_id && t.session_id == caller_room)
        {
            return Err(guest_turn_refusal());
        }
        // Refuse if this subscription follows any owner notification sources.
        let followed_sources = self
            .followed_notification_sources(sub_id)
            .map_err(|_| guest_turn_refusal())?;
        if !followed_sources.is_empty() {
            return Err(guest_turn_refusal());
        }
        Ok(())
    }

    fn authorize_guest_update_agent_config(
        &self,
        caller_agent_id: &str,
        caller_room: &str,
        r: &UpdateAgentConfigRequest,
    ) -> Result<(), DaemonError> {
        if r.session_id != caller_room {
            return Err(guest_turn_refusal());
        }
        let session = self
            .owned
            .session_store
            .get_session(caller_room)
            .map_err(|_| guest_turn_refusal())?;
        let target = self
            .owned
            .agent_store
            .get_agent(&r.agent_id)
            .map_err(|_| guest_turn_refusal())?;
        if target.session_id() != caller_room {
            return Err(guest_turn_refusal());
        }
        let before = self.owned.agent_store.effective_execution_config(
            &session,
            &target,
            &self.owned.session_store,
        );
        // Simulate the requested config edits on a clone to compute the exact effective result.
        let mut simulated = target.clone();
        if r.clear_execution_mode {
            simulated.set_execution_mode_override(None);
        } else if let Some(mode) = r.execution_mode {
            simulated.set_execution_mode_override(Some(mode));
        }
        if r.clear_permission_level {
            simulated.set_permission_level_override(None);
        } else if let Some(level) = r.permission_level {
            simulated.set_permission_level_override(Some(level));
        }
        let after = self.owned.agent_store.effective_execution_config(
            &session,
            &simulated,
            &self.owned.session_store,
        );
        if !before.mode.permits(after.mode)
            || !before.permission_level.permits(after.permission_level)
        {
            return Err(guest_turn_refusal());
        }
        // Never widen or clear a context token cap.
        if let Some(current_max) = target.max_context_tokens() {
            if r.clear_max_context_tokens
                || r.max_context_tokens.is_some_and(|next| next > current_max)
            {
                return Err(guest_turn_refusal());
            }
        }
        // Never clear or escape workspace/worktree confinement.
        if r.clear_workspace_id || r.clear_worktree_id {
            return Err(guest_turn_refusal());
        }
        if let Some(ws) = r.workspace_id.as_deref() {
            self.authorize_guest_file_path(caller_room, Some(caller_agent_id), ws)?;
        }
        if let Some(wt) = r.worktree_id.as_deref() {
            self.authorize_guest_file_path(caller_room, Some(caller_agent_id), wt)?;
            // Never widen a narrower existing worktree restriction to a parent directory.
            if let Some(existing_wt) = target.worktree_id() {
                if !path_in_room_file_fence(wt, &[canonical_or_raw(existing_wt)]) {
                    return Err(guest_turn_refusal());
                }
            }
        }
        Ok(())
    }

    fn authorize_guest_set_agent_parent(
        &self,
        caller_room: &str,
        r: &SetAgentParentRequest,
    ) -> Result<(), DaemonError> {
        if r.session_id != caller_room {
            return Err(guest_turn_refusal());
        }
        let session = self
            .owned
            .session_store
            .get_session(caller_room)
            .map_err(|_| guest_turn_refusal())?;
        let target = self
            .owned
            .agent_store
            .get_agent(&r.agent_id)
            .map_err(|_| guest_turn_refusal())?;
        if target.session_id() != caller_room {
            return Err(guest_turn_refusal());
        }
        // Clearing a parent removes parental confinement.
        if target.parent_agent_id().is_some() && r.parent_agent_id.is_none() {
            return Err(guest_turn_refusal());
        }
        if let Some(new_parent_id) = r.parent_agent_id.as_deref() {
            let new_parent = self
                .owned
                .agent_store
                .get_agent(new_parent_id)
                .map_err(|_| guest_turn_refusal())?;
            if new_parent.session_id() != caller_room {
                return Err(guest_turn_refusal());
            }
            let before = self.owned.agent_store.effective_execution_config(
                &session,
                &target,
                &self.owned.session_store,
            );
            let parent_eff = self.owned.agent_store.effective_execution_config(
                &session,
                &new_parent,
                &self.owned.session_store,
            );
            let after_mode = if parent_eff.mode == crate::provider::AgentExecutionMode::Plan
                || target.execution_mode_override()
                    == Some(crate::provider::AgentExecutionMode::Plan)
            {
                crate::provider::AgentExecutionMode::Plan
            } else {
                crate::provider::AgentExecutionMode::Build
            };
            let after_perm = if parent_eff.permission_level
                == crate::provider::AgentPermissionLevel::Required
                || target.permission_level_override()
                    == Some(crate::provider::AgentPermissionLevel::Required)
            {
                crate::provider::AgentPermissionLevel::Required
            } else {
                crate::provider::AgentPermissionLevel::Yolo
            };
            if !before.mode.permits(after_mode) || !before.permission_level.permits(after_perm) {
                return Err(guest_turn_refusal());
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn authorize_guest_spawn_item(
        &self,
        caller_agent_id: &str,
        caller_room: &str,
        daemon_id: &str,
        kernel_ref: Option<&str>,
        slice_ref: Option<&str>,
        worktree_id: Option<&str>,
        execution_mode: Option<crate::provider::AgentExecutionMode>,
        permission_level: Option<crate::provider::AgentPermissionLevel>,
        max_context_tokens: Option<u64>,
    ) -> Result<(), DaemonError> {
        if kernel_ref
            .map(str::trim)
            .is_some_and(|k| !k.is_empty() && k != daemon_id)
        {
            return Err(guest_turn_refusal());
        }
        if slice_ref.map(str::trim).is_some_and(|s| !s.is_empty()) {
            return Err(guest_turn_refusal());
        }
        let session = self
            .owned
            .session_store
            .get_session(caller_room)
            .map_err(|_| guest_turn_refusal())?;
        let caller = self
            .owned
            .agent_store
            .get_agent(caller_agent_id)
            .map_err(|_| guest_turn_refusal())?;
        let caller_eff = self.owned.agent_store.effective_execution_config(
            &session,
            &caller,
            &self.owned.session_store,
        );
        if execution_mode.is_some_and(|mode| !caller_eff.mode.permits(mode))
            || permission_level.is_some_and(|level| !caller_eff.permission_level.permits(level))
        {
            return Err(guest_turn_refusal());
        }
        if let Some(cap) = caller.max_context_tokens() {
            if max_context_tokens.is_none_or(|next| next > cap) {
                return Err(guest_turn_refusal());
            }
        }
        if let Some(wt) = worktree_id.map(str::trim).filter(|s| !s.is_empty()) {
            self.authorize_guest_file_path(caller_room, Some(caller_agent_id), wt)?;
            if let Some(existing_wt) = caller.worktree_id() {
                if !path_in_room_file_fence(wt, &[canonical_or_raw(existing_wt)]) {
                    return Err(guest_turn_refusal());
                }
            }
        }
        Ok(())
    }

    /// Whether `job_ref` belongs to a kernel-owned job recorded for `room_id`.
    pub fn job_belongs_to_room(&self, job_ref: &str, room_id: &str) -> bool {
        self.job_wake_driver
            .as_ref()
            .and_then(|driver| driver.read(job_ref).ok())
            .is_some_and(|record| record.room_id == room_id)
    }

    /// Whether `watcher_id` belongs to a watcher created for `room_id`.
    pub fn watcher_belongs_to_room(&self, watcher_id: &str, room_id: &str) -> bool {
        self.owned
            .durable_state_store
            .watcher(watcher_id)
            .ok()
            .flatten()
            .is_some_and(|record| record.session_id == room_id)
    }

    /// Point 12: whether `allocation_ref` belongs to a machine rented for `room_id`.
    pub fn allocation_belongs_to_room(&self, allocation_ref: &str, room_id: &str) -> bool {
        if let Ok(Some(row)) = self
            .owned
            .durable_state_store
            .acquired_machine(allocation_ref)
        {
            return row.room_id == room_id;
        }
        if let Ok(Some(agent_id)) = self
            .owned
            .durable_state_store
            .acquire_choice_agent_for_allocation(allocation_ref)
        {
            return self.reach_agent_session_id(&agent_id).as_deref() == Some(room_id);
        }
        false
    }

    /// Point 15: canonical root directories belonging to `session_id`'s file fence:
    /// workspace + worktrees + already-linked folders + agent's own `$TMPDIR` + Room attachments.
    pub fn room_file_fence_roots(&self, session_id: &str, agent_id: Option<&str>) -> Vec<PathBuf> {
        let mut roots = Vec::new();
        let mut push_root = |raw: &str| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return;
            }
            let path = expand_home_path(trimmed);
            if let Ok(canon) = std::fs::canonicalize(&path) {
                roots.push(canon);
            } else if path.is_absolute() {
                roots.push(path);
            }
        };
        if let Ok(session) = self.owned.session_store.get_session(session_id) {
            push_root(session.workspace_id());
            push_root(session.worktree_id());
            for assignment in session.worktree_assignments() {
                push_root(assignment.worktree_id());
            }
            for link in session.workspace_links() {
                for attachment in link.attachments() {
                    push_root(attachment.repo_root());
                }
            }
        }
        for agent in self.owned.agent_store.get_session_agents(session_id) {
            if let Some(wt) = agent.worktree_id() {
                push_root(wt);
            }
            if let Some(ws) = agent.workspace_id() {
                push_root(ws);
            }
        }
        if let Some(agent_id) = agent_id {
            if let Some(temp) = crate::agent_temp::dir(session_id, agent_id) {
                if let Ok(canon) = std::fs::canonicalize(&temp) {
                    roots.push(canon);
                } else {
                    roots.push(temp);
                }
            }
            let attach_root =
                crate::boundary_helpers::prompt_attachment_materialization::inline_prompt_attachment_root(
                    session_id, agent_id,
                );
            if let Ok(canon) = std::fs::canonicalize(&attach_root) {
                roots.push(canon);
            } else {
                roots.push(attach_root);
            }
        }
        roots
    }

    /// Point 15: verify `path` resolves (after symlinks) inside `session_id`'s file fence.
    /// Checked at admission and re-checked right before opening.
    pub fn authorize_guest_file_path(
        &self,
        session_id: &str,
        agent_id: Option<&str>,
        path: &str,
    ) -> Result<(), DaemonError> {
        let roots = self.room_file_fence_roots(session_id, agent_id);
        if path_in_room_file_fence(path, &roots) {
            Ok(())
        } else {
            Err(guest_turn_refusal())
        }
    }
}

fn expand_home_path(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
    } else if raw == "~" {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home);
        }
    }
    PathBuf::from(raw)
}

fn canonical_or_raw(raw: &str) -> PathBuf {
    let path = expand_home_path(raw);
    std::fs::canonicalize(&path).unwrap_or(path)
}

/// Resolves `raw_path` after symlinks and checks whether it sits inside any root in `roots`.
/// For paths that do not yet exist (e.g., creating a new file), canonicalizes the nearest
/// existing ancestor and refuses any `..` escape in the remaining tail.
pub fn path_in_room_file_fence(raw_path: &str, roots: &[PathBuf]) -> bool {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || roots.is_empty() {
        return false;
    }
    let expanded = expand_home_path(trimmed);
    if !expanded.is_absolute() {
        return false;
    }
    let Some(resolved) = resolve_real_path(&expanded) else {
        return false;
    };
    roots.iter().any(|root| {
        let canon_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.clone());
        resolved.starts_with(&canon_root)
    })
}

fn resolve_real_path(path: &Path) -> Option<PathBuf> {
    if let Ok(canon) = std::fs::canonicalize(path) {
        return Some(canon);
    }
    let mut tail = Vec::new();
    let mut current = path;
    loop {
        let name = current.file_name()?;
        tail.push(name.to_os_string());
        current = current.parent()?;
        if let Ok(mut canon) = std::fs::canonicalize(current) {
            for component in tail.into_iter().rev() {
                let piece = Path::new(&component);
                if piece
                    .components()
                    .any(|c| !matches!(c, Component::Normal(_)))
                {
                    return None;
                }
                canon.push(component);
            }
            return Some(canon);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_file_fence_rejects_outside_paths_and_symlink_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let own = dir.path().join("own");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let own_file = own.join("ok.txt");
        let out_file = outside.join("secret.txt");
        std::fs::write(&own_file, "ok").unwrap();
        std::fs::write(&out_file, "no").unwrap();
        let roots = vec![std::fs::canonicalize(&own).unwrap()];

        assert!(path_in_room_file_fence(&own_file.to_string_lossy(), &roots));
        assert!(path_in_room_file_fence(
            &own.join("new-sub").join("created.txt").to_string_lossy(),
            &roots
        ));
        assert!(!path_in_room_file_fence(
            &out_file.to_string_lossy(),
            &roots
        ));
        assert!(!path_in_room_file_fence(
            &own.join("..")
                .join("outside")
                .join("secret.txt")
                .to_string_lossy(),
            &roots
        ));
        assert!(!path_in_room_file_fence("relative/path.txt", &roots));

        #[cfg(unix)]
        {
            let link = own.join("escape.txt");
            std::os::unix::fs::symlink(&out_file, &link).unwrap();
            assert!(!path_in_room_file_fence(&link.to_string_lossy(), &roots));
        }
    }
    #[test]
    fn every_local_daemon_request_variant_is_explicitly_decided_for_guest_turns() {
        let request_src = include_str!("../../../../../base/src/local/api/types/request.rs");
        let enum_body = request_src
            .split_once("pub enum LocalDaemonRequest {")
            .expect("LocalDaemonRequest enum")
            .1;
        let mut protocol_variants = std::collections::BTreeSet::new();
        for line in enum_body.lines().take_while(|line| *line != "}") {
            let named = line.strip_prefix("    ").unwrap_or_default();
            if named.starts_with(|c: char| c.is_ascii_uppercase()) {
                let end = named.find(|c: char| !c.is_ascii_alphanumeric());
                protocol_variants.insert(&named[..end.unwrap_or(named.len())]);
            }
        }
        assert!(
            protocol_variants.len() >= 590,
            "parsed all request variants"
        );

        const ALLOWED_UNSCOPED: &[&str] = &[
            "GetAgentReleaseNotes",
            "GetCredentialVaultStatus",
            "GetDaemonHealth",
            "GetProviderAccountProfile",
            "GetProviderAuthStatus",
            "GetProviderCommandCatalogs",
            "GetProviderUsageSnapshot",
            "GetTerminalCommandCatalog",
            "GetUserConfigSchema",
            "GetVaultSecretStatus",
            "ListProviderAccountProfiles",
            "PreviewWorkflowSchedule",
            "SetAppAgentRule",
        ];
        const STATUS_ONLY_ALLOWED: &[&str] = &["Dictation", "Voice"];
        const OWN_ROOM: &[&str] = &[
            "AbortMetaagentTask",
            "AckMetaagentEvents",
            "AckWorkflowTurn",
            "AcknowledgeAgentOutputSeen",
            "AddWorkflowEdge",
            "AddWorkflowNode",
            "AliasAgent",
            "AliasSession",
            "AliasWorkflow",
            "AliasWorkflowEndpoint",
            "AppendNativeProviderOutput",
            "AppendNativeProviderOutputBatch",
            "ApplyWorkflowCode",
            "ApplyWorkflowCodeArtifact",
            "ApplyWorkflowDesignOp",
            "AttachSessionView",
            "AttachToSession",
            "BindWorkflowCodeSource",
            "BindWorkflowEndpoint",
            "CancelActivePrompt",
            "CancelAgentTask",
            "CancelAgentWait",
            "CancelAgentWake",
            "CancelQueuedPrompt",
            "CancelRoomEnvironmentAction",
            "CancelWorkflowRun",
            "CaptureRoomEnvironmentScreenshot",
            "CaptureScreenshot",
            "ClearWorkflowPromptQueue",
            "ClearWorkflowRunAttention",
            "CommitWorkspaceChanges",
            "CompletePrompt",
            "ControlRoomWorkflowRuns",
            "CreateAgentWorkflow",
            "CreateWorkflow",
            "CreateWorkflowCodeArtifact",
            "CreateWorkflowEndpoint",
            "CreateWorkflowPromptQueue",
            "CreateWorkflowSchedule",
            "CreateWorkflowWatchdog",
            "CreateWorkspaceLink",
            "CreateWorkspaceWorktree",
            "DeleteFinishedAgents",
            "DeleteWorkflowCodeArtifact",
            "DeleteWorkspaceWorktree",
            "DestroyAgent",
            "DetachFromSession",
            "DetachWorkspaceLink",
            "DismissRoomSetup",
            "EditFile",
            "ExportWorkflowCodeArtifact",
            "ExportWorkflowCodePackage",
            "ExportWorkflowCodeSource",
            "ForkAgent",
            "GenerateWorkspaceCommitMessage",
            "GetAgentDeadline",
            "GetAgentSettings",
            "GetAgentUsageSnapshot",
            "GetMachineRoomResources",
            "GetMetaagentTurnBlob",
            "GetMetaagentTurnOverview",
            "GetPaneFeed",
            "GetPromptInputHistory",
            "GetProviderRun",
            "GetRemoteJobPolicy",
            "GetRoomEnvironmentEvents",
            "GetRoomEnvironmentResourceInventory",
            "GetRoomEnvironmentSlice",
            "GetRoomEnvironmentState",
            "GetRoomEnvironmentTabAccessibility",
            "GetSessionHistoryBlobContent",
            "GetSessionHistoryBlobContents",
            "GetSessionHistoryOutline",
            "GetSessionState",
            "GetSessionUsage",
            "GetWorkflowCodeArtifact",
            "GetWorkflowRegistryEntry",
            "GetWorkflowRun",
            "GetWorkspaceFileContent",
            "GetWorkspaceGitOverview",
            "GetWorkspaceLiveSyncStatus",
            "HideAgent",
            "HideSubAgents",
            "ImportWorkflowCodeArtifact",
            "ImportWorkflowCodePackage",
            "InspectGit",
            "InvokeWorkflowEndpoint",
            "LaunchProviderRun",
            "LaunchProviderRuns",
            "ListAgents",
            "ListDescendants",
            "ListFinishedRoomWork",
            "ListMetaagentEvents",
            "ListQueuedWorkflowPrompts",
            "ListRoomEnvironmentActionHistory",
            "ListSessionMembers",
            "ListWorkflowCodeArtifacts",
            "ListWorkflowPromptQueues",
            "ListWorkflowRegistry",
            "ListWorkflowRuns",
            "ListWorkflowSchedules",
            "ListWorkflowWatchdogs",
            "ListWorkflows",
            "ListWorkspaceFiles",
            "ListWorkspaceLinks",
            "ListWorkspaceWorktrees",
            "LoadWorkflowRegistryEntry",
            "NativeProviderServer",
            "PauseMetaagentTask",
            "PauseWorkflowRun",
            "PeekAgentTranscript",
            "PollRuntimeNotices",
            "PumpTerminalOutput",
            "ReadAgentTranscriptEntry",
            "ReadDirectoryTree",
            "ReadFile",
            "ReadMetaagentEvent",
            "ReadRoomEnvironmentClipboard",
            "ReadRoomEnvironmentScreenshotChunk",
            "RebuildWorkflowCodeSource",
            "ReleaseRoomEnvironmentInput",
            "RemoveQueuedWorkflowPrompt",
            "RemoveWorkflowEdge",
            "RemoveWorkflowNode",
            "RemoveWorkflowPromptQueue",
            "RemoveWorkflowSchedule",
            "RemoveWorkflowWatchdog",
            "RequestRoomEnvironmentInputTakeover",
            "ResizeTerminal",
            "ResolveWorkflow",
            "ResumeMetaagentTask",
            "ResumeWorkflowRun",
            "RetryRoomEnvironment",
            "RetryRoomSetup",
            "RoomBrowserArtifact",
            "RoomTerminal",
            "RunAgentUtility",
            "RunWorkflowCode",
            "RunWorkflowCodeArtifact",
            "RunWorkflowRegistryEntry",
            "SearchMetaagentCommands",
            "SendTerminalInput",
            "SetRoomBrowserBar",
            "SetWorkflowFlushContext",
            "SetWorkflowNodeCanCompleteRun",
            "SetWorkflowNodeCanEmitIntermediateOutput",
            "SetWorkflowNodeIntermediateOutputSchema",
            "SetWorkflowNodeMaxTurns",
            "SetWorkflowNodeWaitForAllInputs",
            "SetWorkflowResponsible",
            "SetWorkflowRunOutputSchema",
            "SetWorkflowScheduleEnabled",
            "SetWorkflowWatchdogEnabled",
            "ShowWorkspaceLink",
            "StartRoomEnvironment",
            "StartSessionProcessNow",
            "SteerActivePrompt",
            "SteerQueuedPrompt",
            "StopRoomEnvironment",
            "StopSessionProcesses",
            "StoreTransferredFile",
            "SubmitPrompt",
            "SubmitPrompts",
            "SubmitRoomEnvironmentAction",
            "SubmitRoomEnvironmentBrowserAction",
            "UndoTurn",
            "UpdateAgentProfile",
            "UpdateAgentProfileAtTurnEnd",
            "UpdateAgentSubstitutes",
            "UpdateMetaagentTask",
            "UpdateProviderRunSelection",
            "UpdateQueuedPrompt",
            "UpdateQueuedWorkflowPrompt",
            "UpdateRoomEnvironmentPointer",
            "UpdateRoomEnvironmentViewport",
            "UpdateWorkflowCanvasLayout",
            "UpdateWorkflowCodeArtifact",
            "UpdateWorkflowCodeSourceFromWorkflow",
            "UpdateWorkflowNodeInstructions",
            "UpdateWorkflowPromptQueue",
            "ValidateWorkflowCode",
            "ValidateWorkflowHandoff",
            "WorkflowGate",
        ];
        const CUSTOM: &[&str] = &[
            "AckEvents",
            "AttachWorkspaceLink",
            "Call",
            "CallUserAppView",
            "CaptureVisibleRegion",
            "CheckProjectEnvironment",
            "ControlPlane",
            "GetClientCatalogRevisions",
            "GetClientCatalogSnapshot",
            "GetEnvironmentOperation",
            "GetEventSubscription",
            "GetProjectEnvironment",
            "GetProviderCatalog",
            "GrantAgentExtension",
            "HeartbeatAttachments",
            "InspectAppView",
            "ListAppAutomations",
            "ListAppInstallations",
            "ListEvents",
            "ListKernelDirectory",
            "LockCredentialVault",
            "MachineAcquisition",
            "QueryRecall",
            "ReadKernelFile",
            "RequestNativeProviderTurnInteraction",
            "ResolveSession",
            "RespondToInteraction",
            "RestoreKernelTrash",
            "RevokeAgentExtension",
            "RunCommand",
            "SearchRecall",
            "SemanticSearchRecall",
            "SetAgentDeadline",
            "SetAgentParent",
            "SetAppViewPanel",
            "SetUsageAlert",
            "SkillsV2",
            "SpawnAgent",
            "SpawnAgents",
            "StatKernelFile",
            "SubscribeEvents",
            "TrashKernelFiles",
            "UnsubscribeEvents",
            "UpdateAgentConfig",
            "WaitEvents",
            "WatchKernelResources",
            "Watcher",
            "WriteKernelFile",
        ];
        const REFUSED_BY_DEFAULT: &[&str] = &[
            "AbortAppPackageUpload",
            "AcceptAppHostAction",
            "AccountJoin",
            "ActivateWorkflowPublicationRuntime",
            "AddWorkflowRegistryEntry",
            "AddWorkflowRegistryEntryFromWorkflow",
            "AnswerUiAction",
            "AnswerUserDomainInteraction",
            "AppViewPrepareReady",
            "ApplyComponentUpdate",
            "ApproveBrowserImport",
            "ApproveCloudRelayLogin",
            "ApproveRemoteMachine",
            "ArchiveProject",
            "ArmDeploymentCredentialEnrollment",
            "Assistants",
            "AttachWorkflowNotification",
            "AuthorizeBrowserImportSource",
            "BeginAppDevPush",
            "BeginAppInstall",
            "BeginAppPackageUpload",
            "BeginAppPublisherEnrollment",
            "BeginAppUpdate",
            "BindRoomEnvironmentSlice",
            "BindWorkflowPublicationDeployment",
            "BrowseEventGeneratorCategory",
            "BrowseEventGeneratorEvents",
            "CancelAppInstallOperation",
            "CancelAppOAuth",
            "CancelAppPublisherEnrollment",
            "CancelBrowserImport",
            "CancelEnvironmentOperation",
            "CancelFileTransfer",
            "CancelProviderLogin",
            "ClaimBrowserImportSource",
            "ClientAppView",
            "CloseUserAppView",
            "CloudAccountKernels",
            "CloudRelayStatus",
            "ConfigureAppAutomation",
            "ConfigureRelay",
            "ConfigureRelayIssuer",
            "ConnectCloudRelay",
            "ControlAppWorker",
            "ControlWorkflowPublicationRuntime",
            "CopyProviderAccountFromKernel",
            "CopyProviderAccountToKernel",
            "CopyVaultEntryToKernel",
            "CoverKernelAccessJob",
            "CoverKernelAccessProcess",
            "CreateAgentTrigger",
            "CreateAppInboxRoute",
            "CreateCredentialVault",
            "CreateFolderSync",
            "CreatePairingInvite",
            "CreateProject",
            "CreateProviderAccountProfile",
            "CreateSession",
            "CreateSessionInvite",
            "CreateSlice",
            "CreateSliceBackup",
            "CreateTerminalPairingLink",
            "CreateWorkflowPublication",
            "CreateWorkspaceDirectory",
            "CycleAgentFocus",
            "DeclineAppFolderRequest",
            "DeleteAgentTrigger",
            "DeleteCredentialSecret",
            "DeleteKernel",
            "DeleteProject",
            "DeleteProviderAccountProfileData",
            "DeleteSession",
            "DeleteSlice",
            "DeleteWorkflowRegistryEntry",
            "DetachWorkflowNotification",
            "Device",
            "DisableAppAutomation",
            "DisableWorkflowPublication",
            "DraftProjectEnvironment",
            "EndSession",
            "ExportDebugBundle",
            "ExportWorkflowPublicationPackage",
            "ExtendKernelSudo",
            "FocusAgent",
            "ForgetGatewayKernel",
            "ForgetRemoteMachine",
            "GetAppDevPush",
            "GetAppInstallOperation",
            "GetAppInstallation",
            "GetAppInstallationJournal",
            "GetAppLogs",
            "GetAppOAuthStatus",
            "GetAppPackageUpload",
            "GetAppPublisherEnrollment",
            "GetAppSet",
            "GetAppViewOperation",
            "GetAppWorker",
            "GetConnector",
            "GetConnectorAdapter",
            "GetCredential",
            "GetEnvironment",
            "GetEventConnection",
            "GetEventDeliveryStatus",
            "GetEventGeneratorCatalogLanding",
            "GetEventGeneratorDetail",
            "GetFileTransfer",
            "GetFolderSyncStatus",
            "GetGatewayCommandStatus",
            "GetKernelAccessStatus",
            "GetKernelResourceTelemetry",
            "GetManagedContextLaunchTarget",
            "GetManagedContextTransferStatus",
            "GetMcpServer",
            "GetPersonInbox",
            "GetPromptSetting",
            "GetProviderLoginStatus",
            "GetRoomListSnapshot",
            "GetScript",
            "GetSlice",
            "GetSliceDisplayEndpoint",
            "GetSliceLogs",
            "GetSliceStateStatus",
            "GetUserAppViewFrontend",
            "GetUserConfig",
            "GetWorkflowPublication",
            "GrantAppAccount",
            "GrantAppConnection",
            "GrantAppFile",
            "GrantAppFolder",
            "ImportExternalProviderAgent",
            "ImportExternalProviderSession",
            "ImportMcpServers",
            "ImportNativeProviderAccountProfile",
            "ImportProjectEnvironmentEntries",
            "ImportProviderCapabilities",
            "ImportSliceProviderAuth",
            "InspectAppConfirmationInput",
            "InstallEventConnection",
            "InstallMcpServer",
            "InvokeAgentTrigger",
            "IssueCloudRelayClientToken",
            "IssueOwnMachineEnrollment",
            "IssueRelayClientToken",
            "JoinKernelLink",
            "JoinPairingInvite",
            "JoinSessionInvite",
            "JoinTerminalPairingLink",
            "KernelBrowser",
            "KernelTerminal",
            "LinkProviderAccountProfile",
            "ListAppAccounts",
            "ListAppAgentPermissions",
            "ListAppAgentRules",
            "ListAppConnections",
            "ListAppFolderGrants",
            "ListAppInboxRoutes",
            "ListArchivedSessions",
            "ListCloudRelayLoginApprovals",
            "ListComponentUpdates",
            "ListConnectorAdapters",
            "ListConnectors",
            "ListCredentials",
            "ListEnvironments",
            "ListEventConnectionDependencies",
            "ListEventConnectionEvents",
            "ListEventConnectionResources",
            "ListEventConnections",
            "ListEventGeneratorResources",
            "ListExternalProviderSessions",
            "ListFileTransfers",
            "ListFolderSyncs",
            "ListGatewayKernels",
            "ListHomeExtensionAudit",
            "ListInboxCards",
            "ListKernelAccessGrants",
            "ListMcpServers",
            "ListNotificationSources",
            "ListNotificationSubscriptions",
            "ListOwnerInteractions",
            "ListPairedClients",
            "ListProjects",
            "ListPromptSettings",
            "ListProviderAccountCopyOffers",
            "ListProviderProcesses",
            "ListRemoteMachineKernels",
            "ListRemoteMachines",
            "ListRoomListSessions",
            "ListScripts",
            "ListSessions",
            "ListSliceAudit",
            "ListSlices",
            "ListTerminals",
            "ListUserAppViews",
            "ListWorkflowNotifications",
            "ListWorkflowPublications",
            "LogoutCloudRelay",
            "LogoutProvider",
            "ManageCredentialVault",
            "MaterializeWorkflowPublication",
            "Messages",
            "MoveAgentToLocal",
            "MoveAgentToRemote",
            "Notes",
            "ObserveEventConnectionAuthorization",
            "ObserveKernelRuntimeIdentity",
            "OpenAgentTriggerVisitor",
            "OpenAppExternalFiles",
            "OpenUserAppView",
            "OwnerVault",
            "OwnerView",
            "PauseAppAutomation",
            "PersonContacts",
            "PollCloudRelayLogin",
            "PreflightProviderAccountPortability",
            "PrepareBrowserImport",
            "PrepareDeploymentApps",
            "PreviewDeploymentApps",
            "PreviewPromptSetting",
            "PutAppPackageUploadChunk",
            "QueryFreshRemoteMachineKernels",
            "ReadAgentTriggerHttpOptions",
            "ReadAgentTriggerPicture",
            "ReadAgentTriggerReply",
            "ReadAgentTriggerTranscript",
            "ReadAgentVisitorAccess",
            "ReadLocalUiState",
            "ReadNotificationTrace",
            "ReadPersonAsset",
            "ReconnectEventConnection",
            "RecordPairedClient",
            "RecordPromptInputHistory",
            "RefreshEventConnection",
            "RefreshExternalProviderSessions",
            "RefreshProviderAccountProfile",
            "RegisterConnector",
            "RegisterConnectorAdapter",
            "RegisterCredential",
            "RegisterEnvironment",
            "RegisterScript",
            "RegisterUiSurface",
            "RegisterWorkflowNotificationSource",
            "RegisterWorkflowPublicationEndpoint",
            "RelayIssuerStatus",
            "RelayStatus",
            "RemoteEnvironmentOperation",
            "RemoveAppInboxRoute",
            "RemoveConnector",
            "RemoveConnectorAdapter",
            "RemoveCredential",
            "RemoveEnvironment",
            "RemoveEventConnection",
            "RemoveFolderSync",
            "RemoveNotificationSubscription",
            "RemoveProviderAccountProfile",
            "RemoveScript",
            "RemoveSliceProviderAuth",
            "RenameProject",
            "RenameProviderAccountProfile",
            "RenewKernelSudoRequester",
            "ReplayEventConnectionEvent",
            "ReportPaneSettings",
            "RequestCredentialEnrollmentInteraction",
            "RequestKernelAccess",
            "RequestKernelSudo",
            "RequestVaultSecret",
            "ResendTriggerDelivery",
            "ResetAllPromptSettings",
            "ResetPromptSetting",
            "ResetSliceState",
            "ResolveEnvironmentProposal",
            "ResolveKernelClientConnection",
            "RespondToHandoff",
            "RestartKernel",
            "RestoreAppDataSnapshot",
            "RestoreProject",
            "RestoreSession",
            "RestoreSliceBackup",
            "RevokeAppAccount",
            "RevokeAppAgentPermission",
            "RevokeAppConnection",
            "RevokeAppFileGrants",
            "RevokeAppFolderGrant",
            "RevokeKernelAccessGrant",
            "RevokePairedClient",
            "RevokeSessionInvite",
            "RunProjectEnvironmentSetup",
            "RunRemoteProjectEnvironmentSetup",
            "RunSessionProcessRemotely",
            "SaveAppFileExport",
            "SaveLocalUiState",
            "SaveProjectEnvironment",
            "SaveSliceState",
            "SealCredentialVaultKey",
            "SearchEventGeneratorCatalog",
            "SearchWorkspaceDirectories",
            "SendProviderLoginInput",
            "SendProviderLoginVaultEntry",
            "SetAppAgentPermission",
            "SetAppInboxRoutePaused",
            "SetAppNotificationRule",
            "SetCredentialSecret",
            "SetCredentialVaultUnlockAtStart",
            "SetDefaultProviderAccountProfile",
            "SetFolderSyncPaused",
            "SetInboxCardState",
            "SetInboxMute",
            "SetMachineName",
            "SetProjectEnvironmentSecret",
            "SetProjectPinned",
            "SetProviderAccountCredential",
            "SetRemoteJobPolicy",
            "SetRoomPinned",
            "SetUserConfigValue",
            "SetWorkspaceLiveSyncMode",
            "SkipComponentUpdate",
            "StartAppOAuth",
            "StartCloudRelayLogin",
            "StartEventGeneratorAuthorization",
            "StartFileTransfer",
            "StartManagedContextTransfer",
            "StartProviderLogin",
            "StartSlice",
            "StartSliceProviderLogin",
            "StopSlice",
            "Store",
            "SubscribeUserAppViews",
            "SuggestSessionAlias",
            "SyncPersonDoc",
            "SyncRemoteExtensionManifest",
            "TeardownProviderProcesses",
            "TestAppInboxRoute",
            "TestConnector",
            "TestEventConnection",
            "TestNotificationSubscription",
            "UninstallApp",
            "UninstallMcpServer",
            "UnlockCredentialVault",
            "UnregisterUiSurface",
            "UnsetUserConfigValue",
            "UpdateAgentTrigger",
            "UpdateMcpServer",
            "UpdateNotificationSubscription",
            "UpdateProjectWorkspaces",
            "UpdatePromptSetting",
            "UpdateSessionConfig",
            "UpdateUiState",
            "UpsertConnector",
            "UpsertCredential",
            "ValidateScript",
            "VoiceConversation",
            "WritePersonAsset",
        ];

        let mut decided = std::collections::BTreeSet::new();
        for group in [
            ALLOWED_UNSCOPED,
            STATUS_ONLY_ALLOWED,
            OWN_ROOM,
            CUSTOM,
            REFUSED_BY_DEFAULT,
        ] {
            for &name in group {
                assert!(decided.insert(name), "duplicate request decision: {name}");
            }
        }
        let missing: Vec<_> = protocol_variants.difference(&decided).copied().collect();
        let stale: Vec<_> = decided.difference(&protocol_variants).copied().collect();
        assert!(
            missing.is_empty() && stale.is_empty(),
            "LocalDaemonRequest guest-turn decision drift: missing={missing:?} stale={stale:?}"
        );

        // Verify runtime `classify_guest_turn_request` is allowlist-only: every allowed variant is
        // named in it, and ZERO refused-by-default variants appear in its match body.
        let gate_src = include_str!("guest_turn_gate.rs");
        let fn_body = gate_src
            .split_once("pub fn classify_guest_turn_request(")
            .unwrap()
            .1
            .split_once("pub fn guest_turn_refusal()")
            .unwrap()
            .0;
        assert!(
            fn_body.contains("_ => GuestTurnRule::Refused"),
            "classify_guest_turn_request must default-deny unknown variants"
        );
        for &name in ALLOWED_UNSCOPED
            .iter()
            .chain(STATUS_ONLY_ALLOWED.iter())
            .chain(OWN_ROOM.iter())
            .chain(CUSTOM.iter())
        {
            assert!(
                fn_body.contains(&format!("R::{name}("))
                    || fn_body.contains(&format!("R::{name} {{")),
                "allowed request {name} missing from classify_guest_turn_request allowlist"
            );
        }
        for &name in REFUSED_BY_DEFAULT {
            assert!(
                !fn_body.contains(&format!("R::{name}("))
                    && !fn_body.contains(&format!("R::{name} {{")),
                "refused request {name} must not be listed in allowlist-only classify_guest_turn_request"
            );
        }
    }
}
