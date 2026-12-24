// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::local::LocalDaemonRequest;

use super::KernelCommandPriority;

#[derive(Debug)]
pub(super) struct LocalRequestMetadata {
    pub(super) command_type: &'static str,
    pub(super) priority: KernelCommandPriority,
    pub(super) session_id: Option<String>,
    pub(super) attachment_id: Option<String>,
    pub(super) agent_id: Option<String>,
    pub(super) provider_run_id: Option<String>,
    pub(super) workflow_run_id: Option<String>,
    pub(super) node_run_id: Option<String>,
}

impl LocalRequestMetadata {
    fn new(command_type: &'static str, priority: KernelCommandPriority) -> Self {
        Self {
            command_type,
            priority,
            session_id: None,
            attachment_id: None,
            agent_id: None,
            provider_run_id: None,
            workflow_run_id: None,
            node_run_id: None,
        }
    }

    fn session(mut self, session_id: &str) -> Self {
        self.session_id = Some(session_id.to_string());
        self
    }

    fn attachment(mut self, attachment_id: &str) -> Self {
        self.attachment_id = Some(attachment_id.to_string());
        self
    }

    fn agent(mut self, agent_id: &str) -> Self {
        self.agent_id = Some(agent_id.to_string());
        self
    }

    fn optional_session(mut self, session_id: Option<&str>) -> Self {
        if let Some(session_id) = session_id {
            self.session_id = Some(session_id.to_string());
        }
        self
    }

    fn optional_agent(mut self, agent_id: Option<&str>) -> Self {
        if let Some(agent_id) = agent_id {
            self.agent_id = Some(agent_id.to_string());
        }
        self
    }

    fn provider_run(mut self, provider_run_id: &str) -> Self {
        self.provider_run_id = Some(provider_run_id.to_string());
        self
    }

    fn workflow_run(mut self, workflow_run_id: &str) -> Self {
        self.workflow_run_id = Some(workflow_run_id.to_string());
        self
    }
}

pub(super) fn local_request_metadata(request: &LocalDaemonRequest) -> LocalRequestMetadata {
    use KernelCommandPriority::{Background, Interactive, Normal};

    match request {
        LocalDaemonRequest::SetRoomPinned(request) => {
            LocalRequestMetadata::new("room.pin", Interactive).session(&request.session_id)
        }
        LocalDaemonRequest::Notes(_) => LocalRequestMetadata::new("notes", Normal),
        LocalDaemonRequest::Dictation(_) => LocalRequestMetadata::new("dictation", Normal),
        LocalDaemonRequest::Call(_) => LocalRequestMetadata::new("call", Normal),
        LocalDaemonRequest::Messages(_) => LocalRequestMetadata::new("messages", Normal),
        LocalDaemonRequest::Voice(_) => LocalRequestMetadata::new("voice", Normal),
        LocalDaemonRequest::VoiceConversation(_) => {
            LocalRequestMetadata::new("voice_conversation", Normal)
        }
        LocalDaemonRequest::KernelBrowser(_) => LocalRequestMetadata::new("kernel_browser", Normal),
        LocalDaemonRequest::CaptureVisibleRegion(_) => {
            LocalRequestMetadata::new("screenshot.capture", Normal)
        }
        LocalDaemonRequest::BeginAppPublisherEnrollment(request) => {
            LocalRequestMetadata::new("app.publisher.begin", Interactive).optional_session(
                (request.session_id.len() <= 128).then_some(request.session_id.as_str()),
            )
        }
        LocalDaemonRequest::GetAgentUsageSnapshot(request) => {
            LocalRequestMetadata::new("agent.usage_snapshot.get", Normal)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::SetUsageAlert(request) => match &request.target {
            crate::local::UsageAlertTarget::Agent {
                session_id,
                agent_id,
            } => LocalRequestMetadata::new("usage_alert.set", Normal)
                .session(session_id)
                .agent(agent_id),
            crate::local::UsageAlertTarget::Account { .. } => {
                LocalRequestMetadata::new("usage_alert.set", Normal)
            }
        },
        LocalDaemonRequest::BeginAppInstall(request) => {
            LocalRequestMetadata::new("app.install.begin", Interactive).optional_session(
                (request.session_id.len() <= 128).then_some(request.session_id.as_str()),
            )
        }
        LocalDaemonRequest::BeginAppDevPush(request) => {
            LocalRequestMetadata::new("app.dev.push", Interactive).optional_session(
                (request.session_id.len() <= 128).then_some(request.session_id.as_str()),
            )
        }
        LocalDaemonRequest::GetAppDevPush(request) => {
            LocalRequestMetadata::new("app.dev.status", Normal).optional_session(
                (request.session_id.len() <= 128).then_some(request.session_id.as_str()),
            )
        }
        LocalDaemonRequest::BeginAppUpdate(request) => {
            LocalRequestMetadata::new("app.update.begin", Interactive).optional_session(
                (request.session_id.len() <= 128).then_some(request.session_id.as_str()),
            )
        }
        LocalDaemonRequest::PrepareBrowserImport(request) => {
            LocalRequestMetadata::new("browser.import.prepare", Interactive)
                .session(&request.selection.session_id)
                .attachment(&request.selection.attachment_id)
        }
        LocalDaemonRequest::ApproveBrowserImport(request) => {
            LocalRequestMetadata::new("browser.import.approve", Interactive)
                .session(&request.selection.session_id)
                .attachment(&request.selection.attachment_id)
        }
        LocalDaemonRequest::ClaimBrowserImportSource(request) => {
            LocalRequestMetadata::new("browser.import.source.claim", Interactive)
                .session(&request.selection.session_id)
                .attachment(&request.selection.attachment_id)
        }
        LocalDaemonRequest::AuthorizeBrowserImportSource(request) => {
            LocalRequestMetadata::new("browser.import.source.authorize", Interactive)
                .session(&request.selection.session_id)
                .attachment(&request.selection.attachment_id)
        }
        LocalDaemonRequest::CancelBrowserImport(request) => {
            LocalRequestMetadata::new("browser.import.cancel", Interactive)
                .session(&request.session_id)
                .attachment(&request.attachment_id)
        }
        LocalDaemonRequest::BindRoomEnvironmentSlice(request) => {
            LocalRequestMetadata::new("environment.slice.bind", Interactive)
                .session(&request.session_id)
        }
        LocalDaemonRequest::GetRoomEnvironmentSlice(request) => {
            LocalRequestMetadata::new("environment.slice.get", Normal).session(&request.session_id)
        }
        LocalDaemonRequest::GetRoomEnvironmentResourceInventory(request) => {
            LocalRequestMetadata::new("environment.resource_inventory.get", Normal)
                .session(&request.session_id)
        }
        LocalDaemonRequest::GetRoomEnvironmentTabAccessibility(request) => {
            LocalRequestMetadata::new("environment.tab.accessibility.get", Normal)
                .session(&request.session_id)
        }
        LocalDaemonRequest::RoomTerminal(request) => {
            LocalRequestMetadata::new("terminal.room", Normal).session(&request.session_id)
        }
        LocalDaemonRequest::RunCommand(request) => {
            let metadata = LocalRequestMetadata::new("command.run", Normal);
            match request.target.session_id() {
                Some(id) => metadata.session(id),
                None => metadata,
            }
        }
        LocalDaemonRequest::KernelTerminal(_) => {
            LocalRequestMetadata::new("terminal.kernel", Normal)
        }
        LocalDaemonRequest::RoomBrowserArtifact(request) => {
            LocalRequestMetadata::new("environment.browser.artifact", Normal)
                .session(&request.session_id)
        }
        LocalDaemonRequest::CaptureRoomEnvironmentScreenshot(request) => {
            LocalRequestMetadata::new("environment.screenshot.capture", Normal)
                .session(&request.session_id)
        }
        LocalDaemonRequest::ReadRoomEnvironmentScreenshotChunk(request) => {
            LocalRequestMetadata::new("environment.screenshot.read", Normal)
                .session(&request.session_id)
        }
        LocalDaemonRequest::CreateSession(_) => {
            LocalRequestMetadata::new("session.create", Interactive)
        }
        LocalDaemonRequest::AttachToSession(request) => {
            LocalRequestMetadata::new("session.attach", Interactive).session(&request.session_id)
        }
        LocalDaemonRequest::AttachSessionView(request) => {
            LocalRequestMetadata::new("session.view.attach", Interactive)
                .session(&request.session_id)
        }
        LocalDaemonRequest::GetPaneFeed(request) => {
            LocalRequestMetadata::new("pane_feed.get", Normal).session(&request.session_id)
        }
        LocalDaemonRequest::ReportPaneSettings(request) => {
            LocalRequestMetadata::new("pane_feed.report_settings", Interactive)
                .session(&request.session_id)
        }
        LocalDaemonRequest::DetachFromSession(request) => {
            LocalRequestMetadata::new("session.detach", Interactive)
                .attachment(&request.attachment_id)
        }
        LocalDaemonRequest::CreateWorkspaceLink(request) => {
            LocalRequestMetadata::new("workspace_link.create", Normal).session(&request.session_id)
        }
        LocalDaemonRequest::ListWorkspaceLinks(request) => {
            LocalRequestMetadata::new("workspace_link.list", Normal).session(&request.session_id)
        }
        LocalDaemonRequest::ShowWorkspaceLink(request) => {
            LocalRequestMetadata::new("workspace_link.show", Normal).session(&request.session_id)
        }
        LocalDaemonRequest::AttachWorkspaceLink(request) => {
            LocalRequestMetadata::new("workspace_link.attach", Normal).session(&request.session_id)
        }
        LocalDaemonRequest::DetachWorkspaceLink(request) => {
            LocalRequestMetadata::new("workspace_link.detach", Normal).session(&request.session_id)
        }
        LocalDaemonRequest::GetWorkspaceLiveSyncStatus(request) => {
            LocalRequestMetadata::new("workspace_live_sync.status", Normal)
                .session(&request.session_id)
        }
        LocalDaemonRequest::SetWorkspaceLiveSyncMode(request) => {
            LocalRequestMetadata::new("workspace_live_sync.mode", Normal)
                .session(&request.session_id)
        }
        LocalDaemonRequest::OwnerVault(_) => LocalRequestMetadata::new("vault.owner", Normal),
        // Creating an assistant makes its thread's Room, as CreateSession does.
        LocalDaemonRequest::Assistants(_) => LocalRequestMetadata::new("assistants", Interactive),
        LocalDaemonRequest::SetProjectEnvironmentSecret(_) => {
            LocalRequestMetadata::new("project.environment.secret.set", Normal)
        }
        LocalDaemonRequest::SetCredentialSecret(request) => {
            LocalRequestMetadata::new("credential.secret.set", Normal)
                .optional_session(request.session_id.as_deref())
                .optional_agent(request.agent_id.as_deref())
        }
        LocalDaemonRequest::DeleteCredentialSecret(request) => {
            LocalRequestMetadata::new("credential.secret.delete", Normal)
                .optional_session(request.session_id.as_deref())
                .optional_agent(request.agent_id.as_deref())
        }
        LocalDaemonRequest::ListProviderAccountCopyOffers(_) => {
            LocalRequestMetadata::new("provider_account.copy_offers", Normal)
        }
        LocalDaemonRequest::CopyProviderAccountFromKernel(_) => {
            LocalRequestMetadata::new("provider_account.copy_from", Interactive)
        }
        LocalDaemonRequest::CopyProviderAccountToKernel(_) => {
            LocalRequestMetadata::new("provider_account.copy", Normal)
        }
        LocalDaemonRequest::CopyVaultEntryToKernel(_) => {
            LocalRequestMetadata::new("vault.entry.copy", Normal)
        }
        LocalDaemonRequest::SetProviderAccountCredential(request) => {
            LocalRequestMetadata::new("provider_account.credential.set", Interactive)
                .optional_session(request.session_id.as_deref())
                .optional_agent(request.agent_id.as_deref())
        }
        LocalDaemonRequest::GetCredentialVaultStatus(_) => {
            LocalRequestMetadata::new("credential_vault.status", Normal)
        }
        LocalDaemonRequest::LockCredentialVault(_) => {
            LocalRequestMetadata::new("credential_vault.lock", Normal)
        }
        LocalDaemonRequest::UnlockCredentialVault(_) => {
            LocalRequestMetadata::new("credential_vault.unlock", Interactive)
        }
        LocalDaemonRequest::CreateCredentialVault(_) => {
            LocalRequestMetadata::new("credential_vault.create", Interactive)
        }
        LocalDaemonRequest::SealCredentialVaultKey(_) => {
            LocalRequestMetadata::new("credential_vault.seal_key", Interactive)
        }
        LocalDaemonRequest::SetCredentialVaultUnlockAtStart(_) => {
            LocalRequestMetadata::new("credential_vault.set_unlock_at_start", Interactive)
        }
        LocalDaemonRequest::ManageCredentialVault(request) => {
            LocalRequestMetadata::new("credential_vault.manage", Interactive)
                .session(&request.session_id)
                .optional_agent(request.agent_id.as_deref())
        }
        LocalDaemonRequest::PreflightProviderAccountPortability(_) => {
            LocalRequestMetadata::new("provider_account.portability.preflight", Interactive)
        }
        LocalDaemonRequest::CloudAccountKernels(request) => {
            LocalRequestMetadata::new(account_kernels_command_type(request), Interactive)
        }
        LocalDaemonRequest::ControlPlane(_) => {
            LocalRequestMetadata::new("control_plane", Interactive)
        }
        LocalDaemonRequest::MachineAcquisition(_) => {
            LocalRequestMetadata::new("machine_acquire", Interactive)
        }
        LocalDaemonRequest::Store(_) => LocalRequestMetadata::new("store", Interactive),
        LocalDaemonRequest::ObserveKernelRuntimeIdentity(_) => {
            LocalRequestMetadata::new("kernel.runtime_identity.observe", Interactive)
        }
        LocalDaemonRequest::StartManagedContextTransfer(_) => {
            LocalRequestMetadata::new("managed_context.transfer.start", Background)
        }
        LocalDaemonRequest::GetManagedContextTransferStatus(_) => {
            LocalRequestMetadata::new("managed_context.transfer.status", Normal)
        }
        LocalDaemonRequest::GetManagedContextLaunchTarget(_) => {
            LocalRequestMetadata::new("managed_context.launch_target.get", Normal)
        }
        LocalDaemonRequest::ExtendKernelSudo(request) => {
            LocalRequestMetadata::new("kernel_access.sudo_extend", Interactive)
                .session(&request.session_id)
                .attachment(&request.attachment_id)
        }
        LocalDaemonRequest::SubmitPrompt(request) => {
            let mut metadata = LocalRequestMetadata::new("prompt.submit", Interactive)
                .session(&request.session_id)
                .attachment(&request.attachment_id);
            if let Some(agent_id) = request.target_agent_id.as_deref() {
                metadata = metadata.agent(agent_id);
            }
            metadata
        }
        LocalDaemonRequest::SubmitPrompts(request) => {
            LocalRequestMetadata::new("prompts.submit", Interactive)
                .session(&request.session_id)
                .attachment(&request.attachment_id)
        }
        LocalDaemonRequest::CreateAgentTrigger(request) => {
            LocalRequestMetadata::new("agent_trigger.create", Interactive)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::UpdateAgentTrigger(request) => {
            LocalRequestMetadata::new("agent_trigger.update", Interactive)
                .session(&request.session_id)
        }
        LocalDaemonRequest::DeleteAgentTrigger(request) => {
            LocalRequestMetadata::new("agent_trigger.delete", Interactive)
                .session(&request.session_id)
        }
        LocalDaemonRequest::InvokeAgentTrigger(request) => {
            LocalRequestMetadata::new("agent_trigger.invoke", Interactive)
                .session(&request.session_id)
        }
        LocalDaemonRequest::ResendTriggerDelivery(request) => {
            LocalRequestMetadata::new("agent_trigger.resend_delivery", Interactive)
                .session(&request.session_id)
        }
        LocalDaemonRequest::ReadAgentVisitorAccess(request) => {
            LocalRequestMetadata::new("agent_trigger.visitor_access", Background)
                .session(&request.session_id)
        }
        LocalDaemonRequest::OpenAgentTriggerVisitor(request) => {
            LocalRequestMetadata::new("agent_trigger.open_visitor", Background)
                .session(&request.session_id)
        }
        LocalDaemonRequest::ReadAgentTriggerPicture(request) => {
            LocalRequestMetadata::new("agent_trigger.image", Background)
                .session(&request.session_id)
        }
        LocalDaemonRequest::ReadAgentTriggerTranscript(request) => {
            LocalRequestMetadata::new("agent_trigger.transcript", Background)
                .session(&request.session_id)
        }
        LocalDaemonRequest::ReadAgentTriggerReply(request) => {
            LocalRequestMetadata::new("agent_trigger.reply", Background)
                .session(&request.session_id)
        }
        LocalDaemonRequest::ReadAgentTriggerHttpOptions(request) => {
            LocalRequestMetadata::new("agent_trigger.http_options", Background)
                .session(&request.session_id)
        }
        LocalDaemonRequest::CancelActivePrompt(request) => {
            let mut metadata = LocalRequestMetadata::new("prompt.cancel", Interactive)
                .session(&request.session_id)
                .attachment(&request.attachment_id);
            if let Some(agent_id) = request.target_agent_id.as_deref() {
                metadata = metadata.agent(agent_id);
            }
            metadata
        }
        LocalDaemonRequest::CancelAgentTask(request) => {
            LocalRequestMetadata::new("agent_task.cancel", Interactive)
                .session(&request.session_id)
                .attachment(&request.attachment_id)
        }
        LocalDaemonRequest::CancelAgentWake(request) => {
            LocalRequestMetadata::new("agent_wake.cancel", Interactive)
                .session(&request.session_id)
                .attachment(&request.attachment_id)
        }
        LocalDaemonRequest::CancelAgentWait(request) => {
            LocalRequestMetadata::new("agent_wait.cancel", Interactive)
                .session(&request.session_id)
                .attachment(&request.attachment_id)
        }
        LocalDaemonRequest::SteerActivePrompt(request) => {
            LocalRequestMetadata::new("prompt.active.steer", Interactive)
                .session(&request.session_id)
                .attachment(&request.attachment_id)
                .agent(&request.target_agent_id)
        }
        LocalDaemonRequest::SteerQueuedPrompt(request) => {
            LocalRequestMetadata::new("prompt.queued.steer", Interactive)
                .session(&request.session_id)
                .attachment(&request.attachment_id)
                .agent(&request.target_agent_id)
        }
        LocalDaemonRequest::CancelQueuedPrompt(request) => {
            LocalRequestMetadata::new("prompt.queued.cancel", Interactive)
                .session(&request.session_id)
                .attachment(&request.attachment_id)
                .agent(&request.target_agent_id)
        }
        LocalDaemonRequest::UpdateQueuedPrompt(request) => {
            LocalRequestMetadata::new("prompt.queued.update", Interactive)
                .session(&request.session_id)
                .attachment(&request.attachment_id)
                .agent(&request.target_agent_id)
        }
        LocalDaemonRequest::ResizeTerminal(request) => {
            LocalRequestMetadata::new("terminal.resize", Interactive).session(&request.session_id)
        }
        LocalDaemonRequest::SendTerminalInput(request) => {
            LocalRequestMetadata::new("terminal.input.send", Interactive)
                .session(&request.session_id)
                .attachment(&request.attachment_id)
        }
        LocalDaemonRequest::PollRuntimeNotices(request) => {
            LocalRequestMetadata::new("runtime_notice.poll", Interactive)
                .session(&request.session_id)
                .attachment(&request.attachment_id)
        }
        LocalDaemonRequest::AcceptAppHostAction(request) => {
            LocalRequestMetadata::new("app.host.accept", Interactive).session(&request.session_id)
        }
        LocalDaemonRequest::RespondToInteraction(request) => {
            LocalRequestMetadata::new("interaction.respond", Interactive)
                .session(&request.session_id)
        }
        LocalDaemonRequest::AnswerUserDomainInteraction(_) => {
            LocalRequestMetadata::new("app.user_view.answer", Interactive)
        }
        LocalDaemonRequest::RespondToHandoff(request) => {
            LocalRequestMetadata::new("interaction.handoff", Interactive)
                .session(&request.session_id)
        }
        LocalDaemonRequest::ArmDeploymentCredentialEnrollment(request) => {
            LocalRequestMetadata::new("credential_enrollment.arm", Normal)
                .session(&request.session_id)
                .attachment(&request.attachment_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::RequestCredentialEnrollmentInteraction(request) => {
            LocalRequestMetadata::new("credential_enrollment.interaction.request", Normal)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::RequestNativeProviderTurnInteraction(request) => {
            LocalRequestMetadata::new("native_provider.interaction.request", Normal)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::NativeProviderServer(request) => {
            LocalRequestMetadata::new("native_provider.server", Normal)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::UpdateSessionConfig(request) => {
            LocalRequestMetadata::new("session.config.update", Interactive)
                .session(&request.session_id)
                .attachment(&request.attachment_id)
        }
        LocalDaemonRequest::UpdateAgentConfig(request) => {
            LocalRequestMetadata::new("agent.config.update", Interactive)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::GetAgentSettings(request) => {
            let mut metadata = LocalRequestMetadata::new("agent.settings.read", Interactive);
            if let Some(session_id) = &request.session_id {
                metadata = metadata.session(session_id);
            }
            metadata
        }
        LocalDaemonRequest::UpdateAgentProfile(request)
        | LocalDaemonRequest::UpdateAgentProfileAtTurnEnd(request) => {
            LocalRequestMetadata::new("agent.profile.update", Interactive)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::SetAgentDeadline(request) => {
            LocalRequestMetadata::new("agent.deadline.set", Normal)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::GetAgentDeadline(request) => {
            LocalRequestMetadata::new("agent.deadline.get", Normal)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::ListDescendants(request) => {
            LocalRequestMetadata::new("agent.descendants.list", Normal)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::AliasAgent(request) => {
            LocalRequestMetadata::new("agent.alias", Interactive)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::UpdateAgentSubstitutes(request) => {
            LocalRequestMetadata::new("agent.substitutes.update", Interactive)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::AliasSession(request) => {
            LocalRequestMetadata::new("session.alias", Interactive).session(&request.session_id)
        }
        LocalDaemonRequest::RetryRoomSetup(request) => {
            LocalRequestMetadata::new("session.setup.retry", Interactive)
                .session(&request.session_id)
        }
        LocalDaemonRequest::DismissRoomSetup(request) => {
            LocalRequestMetadata::new("session.setup.dismiss", Interactive)
                .session(&request.session_id)
        }
        LocalDaemonRequest::FocusAgent(request) => {
            LocalRequestMetadata::new("agent.focus", Interactive)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::AcknowledgeAgentOutputSeen(request) => {
            LocalRequestMetadata::new("agent.output.seen", Interactive)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::CycleAgentFocus(request) => {
            LocalRequestMetadata::new("agent.cycle_focus", Interactive).session(&request.session_id)
        }
        LocalDaemonRequest::GrantAgentExtension(request) => {
            LocalRequestMetadata::new("agent.extension.grant", Interactive)
                .agent(&request.agent_ref)
        }
        LocalDaemonRequest::RevokeAgentExtension(request) => {
            LocalRequestMetadata::new("agent.extension.revoke", Interactive)
                .agent(&request.agent_ref)
        }
        LocalDaemonRequest::SyncRemoteExtensionManifest(request) => {
            LocalRequestMetadata::new("agent.extension.manifest_sync", Interactive)
                .agent(&request.agent_ref)
        }
        LocalDaemonRequest::ListHomeExtensionAudit(request) => {
            LocalRequestMetadata::new("agent.extension.audit", Interactive)
                .agent(&request.agent_ref)
        }
        LocalDaemonRequest::EndSession(request) => {
            LocalRequestMetadata::new("session.end", Interactive).session(&request.session_id)
        }
        LocalDaemonRequest::DeleteSession(request) => {
            LocalRequestMetadata::new("session.delete", Interactive).session(&request.session_ref)
        }
        LocalDaemonRequest::DeleteKernel(_) => LocalRequestMetadata::new("kernel.delete", Normal),
        LocalDaemonRequest::SpawnAgent(request) => {
            LocalRequestMetadata::new("agent.spawn", Interactive).session(&request.session_id)
        }
        LocalDaemonRequest::SpawnAgents(request) => {
            LocalRequestMetadata::new("agents.spawn", Interactive).session(&request.session_id)
        }
        LocalDaemonRequest::UndoTurn(request) => {
            LocalRequestMetadata::new("turn.undo", Interactive).session(&request.session_id)
        }
        LocalDaemonRequest::ForkAgent(request) => {
            LocalRequestMetadata::new("agent.fork", Interactive).session(&request.session_id)
        }
        LocalDaemonRequest::HideAgent(request) => {
            LocalRequestMetadata::new("agent.hide", Interactive)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::HideSubAgents(request) => {
            LocalRequestMetadata::new("agent.sub_agents.hide", Interactive)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::SetAgentParent(request) => {
            LocalRequestMetadata::new("agent.parent.set", Normal)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::DestroyAgent(request) => {
            LocalRequestMetadata::new("agent.destroy", Interactive)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::DeleteFinishedAgents(request) => {
            LocalRequestMetadata::new("agent.delete_finished", Interactive)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::GetSessionUsage(request) => {
            LocalRequestMetadata::new("session.usage", Background).session(&request.session_id)
        }
        LocalDaemonRequest::GetSessionHistoryOutline(request) => {
            LocalRequestMetadata::new("session.history.outline", Background)
                .session(&request.session_id)
        }
        LocalDaemonRequest::GetSessionHistoryBlobContent(request) => {
            LocalRequestMetadata::new("session.history.blob", Background)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::GetSessionHistoryBlobContents(request) => {
            LocalRequestMetadata::new("session.history.blobs", Background)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::PeekAgentTranscript(request) => {
            LocalRequestMetadata::new("agent.transcript.peek", Background)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::ReadAgentTranscriptEntry(request) => {
            LocalRequestMetadata::new("agent.transcript.entry", Background)
                .session(&request.session_id)
                .agent(&request.agent_id)
        }
        LocalDaemonRequest::GetPromptInputHistory(request) => {
            LocalRequestMetadata::new("prompt_input_history.get", Background)
                .session(&request.session_id)
        }
        LocalDaemonRequest::RecordPromptInputHistory(request) => {
            let mut metadata = LocalRequestMetadata::new("prompt_input_history.record", Normal)
                .session(&request.session_id);
            if let Some(attachment_id) = request.attachment_id.as_deref() {
                metadata = metadata.attachment(attachment_id);
            }
            metadata
        }
        LocalDaemonRequest::SearchMetaagentCommands(request) => {
            LocalRequestMetadata::new("metaagent.command.search", Normal)
                .session(&request.session_id)
                .agent(&request.metaagent_id)
        }
        LocalDaemonRequest::GetMetaagentTurnOverview(request) => {
            LocalRequestMetadata::new("metaagent.turn.overview", Normal)
                .session(&request.session_id)
                .agent(&request.metaagent_id)
        }
        LocalDaemonRequest::GetMetaagentTurnBlob(request) => {
            LocalRequestMetadata::new("metaagent.turn.blob", Normal)
                .session(&request.session_id)
                .agent(&request.metaagent_id)
        }
        LocalDaemonRequest::ListMetaagentEvents(request) => {
            LocalRequestMetadata::new("metaagent.event.list", Normal)
                .session(&request.session_id)
                .agent(&request.metaagent_id)
        }
        LocalDaemonRequest::ReadMetaagentEvent(request) => {
            LocalRequestMetadata::new("metaagent.event.read", Normal)
                .session(&request.session_id)
                .agent(&request.metaagent_id)
        }
        LocalDaemonRequest::AckMetaagentEvents(request) => {
            LocalRequestMetadata::new("metaagent.event.ack", Normal)
                .session(&request.session_id)
                .agent(&request.metaagent_id)
        }
        LocalDaemonRequest::UpdateMetaagentTask(request) => {
            LocalRequestMetadata::new("metaagent.task.update", Normal)
                .session(&request.session_id)
                .agent(&request.metaagent_id)
        }
        LocalDaemonRequest::PauseMetaagentTask(request) => {
            LocalRequestMetadata::new("metaagent.task.pause", Normal)
                .session(&request.session_id)
                .agent(&request.metaagent_id)
        }
        LocalDaemonRequest::ResumeMetaagentTask(request) => {
            LocalRequestMetadata::new("metaagent.task.resume", Normal)
                .session(&request.session_id)
                .agent(&request.metaagent_id)
        }
        LocalDaemonRequest::AbortMetaagentTask(request) => {
            LocalRequestMetadata::new("metaagent.task.abort", Normal)
                .session(&request.session_id)
                .agent(&request.metaagent_id)
        }
        LocalDaemonRequest::GetDaemonHealth(_) => {
            LocalRequestMetadata::new("daemon.health.get", Normal)
        }
        LocalDaemonRequest::GetKernelResourceTelemetry(_) => {
            LocalRequestMetadata::new("daemon.resource_telemetry.get", Normal)
        }
        LocalDaemonRequest::ExportDebugBundle(request) => {
            LocalRequestMetadata::new("daemon.debug_bundle.export", Normal)
                .session(&request.session_id)
        }
        LocalDaemonRequest::GetProviderRun(request) => {
            LocalRequestMetadata::new("provider_run.get", Normal)
                .provider_run(&request.provider_run_id)
        }
        LocalDaemonRequest::UpdateProviderRunSelection(request) => {
            LocalRequestMetadata::new("provider_run.selection.update", Normal)
                .session(&request.session_id)
                .provider_run(&request.provider_run_id)
        }
        LocalDaemonRequest::CancelWorkflowRun(request) => {
            LocalRequestMetadata::new("workflow_run.cancel", Normal)
                .session(&request.session_id)
                .workflow_run(&request.workflow_run_ref)
        }
        LocalDaemonRequest::ControlRoomWorkflowRuns(request) => {
            LocalRequestMetadata::new("room_workflow_runs.control", Normal)
                .session(&request.session_id)
        }
        LocalDaemonRequest::PauseWorkflowRun(request) => {
            LocalRequestMetadata::new("workflow_run.pause", Normal)
                .session(&request.session_id)
                .workflow_run(&request.workflow_run_ref)
        }
        LocalDaemonRequest::ResumeWorkflowRun(request) => {
            LocalRequestMetadata::new("workflow_run.resume", Normal)
                .session(&request.session_id)
                .workflow_run(&request.workflow_run_ref)
        }
        LocalDaemonRequest::StopSessionProcesses(request) => {
            LocalRequestMetadata::new("session_process.stop", Normal).session(&request.session_id)
        }
        LocalDaemonRequest::StartSessionProcessNow(request) => {
            LocalRequestMetadata::new("session_process.start_now", Normal)
                .session(&request.session_id)
        }
        _ => LocalRequestMetadata::new(local_request_command_type(request), Normal),
    }
}

fn local_request_command_type(request: &LocalDaemonRequest) -> &'static str {
    match request {
        LocalDaemonRequest::CloudAccountKernels(request) => account_kernels_command_type(request),
        LocalDaemonRequest::ControlPlane(_) => "control_plane",
        LocalDaemonRequest::MachineAcquisition(_) => "machine_acquire",
        LocalDaemonRequest::Store(_) => "store",
        LocalDaemonRequest::SetRoomPinned(_) => "room.pin",
        LocalDaemonRequest::IssueOwnMachineEnrollment(_) => "machine.enroll",
        LocalDaemonRequest::RequestKernelAccess(_) => "kernel_access.request",
        LocalDaemonRequest::GetKernelAccessStatus(_) => "kernel_access.status",
        LocalDaemonRequest::CoverKernelAccessProcess(_) => "kernel_access.cover",
        LocalDaemonRequest::CoverKernelAccessJob(_) => "kernel_access.cover_job",
        LocalDaemonRequest::RequestKernelSudo(_) => "kernel_access.sudo_request",
        LocalDaemonRequest::RequestVaultSecret(_) => "kernel_access.vault_secret_request",
        LocalDaemonRequest::GetVaultSecretStatus(_) => "kernel_access.vault_secret_status",
        LocalDaemonRequest::ExtendKernelSudo(_) => "kernel_access.sudo_extend",
        LocalDaemonRequest::RenewKernelSudoRequester(_) => "kernel_access.sudo_requester_renew",
        LocalDaemonRequest::ListKernelAccessGrants(_) => "kernel_access.list",
        LocalDaemonRequest::RestartKernel(_) => "kernel.restart",
        LocalDaemonRequest::AccountJoin(_) => "accounts.join",
        LocalDaemonRequest::ListOwnerInteractions(_) => "kernel_access.owner_interactions",
        LocalDaemonRequest::RevokeKernelAccessGrant(_) => "kernel_access.revoke",
        LocalDaemonRequest::SubscribeEvents(_) => "events.subscribe",
        LocalDaemonRequest::UnsubscribeEvents(_) => "events.unsubscribe",
        LocalDaemonRequest::GetEventSubscription(_) => "events.subscription",
        LocalDaemonRequest::ListNotificationSources(_) => "events.sources",
        LocalDaemonRequest::ListEvents(_) => "events.list",
        LocalDaemonRequest::WaitEvents(_) => "events.wait",
        LocalDaemonRequest::AckEvents(_) => "events.ack",
        LocalDaemonRequest::ListGatewayKernels(_) => "kernel_gateway.list",
        LocalDaemonRequest::GetGatewayCommandStatus(_) => "kernel_gateway.command_status",
        LocalDaemonRequest::HeartbeatAttachments(_) => "kernel_gateway.heartbeat",
        LocalDaemonRequest::JoinKernelLink(_) => "kernel_gateway.join",
        LocalDaemonRequest::ForgetGatewayKernel(_) => "kernel_gateway.forget",
        LocalDaemonRequest::StatKernelFile(_) => "machine_file.stat",
        LocalDaemonRequest::ListKernelDirectory(_) => "machine_file.list",
        LocalDaemonRequest::ReadKernelFile(_) => "machine_file.read",
        LocalDaemonRequest::WriteKernelFile(_) => "machine_file.write",
        LocalDaemonRequest::TrashKernelFiles(_) => "machine_file.trash",
        LocalDaemonRequest::RestoreKernelTrash(_) => "machine_file.trash_restore",
        LocalDaemonRequest::StartFileTransfer(_) => "machine_file.transfer_start",
        LocalDaemonRequest::GetFileTransfer(_) => "machine_file.transfer_get",
        LocalDaemonRequest::ListFileTransfers => "machine_file.transfer_list",
        LocalDaemonRequest::CancelFileTransfer(_) => "machine_file.transfer_cancel",
        LocalDaemonRequest::CreateFolderSync(_) => "machine_file.folder_sync.create",
        LocalDaemonRequest::ListFolderSyncs(_) => "machine_file.folder_sync.list",
        LocalDaemonRequest::GetFolderSyncStatus(_) => "machine_file.folder_sync.status",
        LocalDaemonRequest::SetFolderSyncPaused(_) => "machine_file.folder_sync.pause",
        LocalDaemonRequest::RemoveFolderSync(_) => "machine_file.folder_sync.remove",
        LocalDaemonRequest::KernelBrowser(_) => "kernel_browser",
        LocalDaemonRequest::Notes(_) => "notes",
        LocalDaemonRequest::Dictation(_) => "dictation",
        // Messages replies hold the person's SMS threads and bodies, which the command cache
        // keeps off the disk by this type.
        LocalDaemonRequest::Messages(_) => "messages",
        // Location replies can hold coordinates, which stay in memory only and never enter
        // durable command results on disk.
        LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::Location(_),
        }) => "device.location",
        // The devices signed in with this phone, and a code that still waits.
        LocalDaemonRequest::Device(crate::local::DeviceRequest {
            command: crate::local::DeviceCommand::SignIns(_),
        }) => "device.sign_ins",
        LocalDaemonRequest::Device(_) => "device",
        LocalDaemonRequest::Call(_) => "call",
        LocalDaemonRequest::Voice(_) => "voice",
        LocalDaemonRequest::VoiceConversation(_) => "voice.conversation",
        LocalDaemonRequest::CaptureVisibleRegion(_) => "screenshot.capture",
        LocalDaemonRequest::BeginAppPublisherEnrollment(_) => "app.publisher.begin",
        LocalDaemonRequest::GetAppPublisherEnrollment(_) => "app.publisher.status",
        LocalDaemonRequest::CancelAppPublisherEnrollment(_) => "app.publisher.cancel",
        LocalDaemonRequest::ListAppInstallations(_) => "app.list",
        LocalDaemonRequest::BeginAppInstall(_) => "app.install.begin",
        LocalDaemonRequest::BeginAppDevPush(_) => "app.dev.push",
        LocalDaemonRequest::GetAppDevPush(_) => "app.dev.status",
        LocalDaemonRequest::BeginAppUpdate(_) => "app.update.begin",
        LocalDaemonRequest::GetAppInstallOperation(_) => "app.install.status",
        LocalDaemonRequest::CancelAppInstallOperation(_) => "app.install.cancel",
        LocalDaemonRequest::BeginAppPackageUpload(_) => "app.package_upload.begin",
        LocalDaemonRequest::PutAppPackageUploadChunk(_) => "app.package_upload.chunk",
        LocalDaemonRequest::GetAppPackageUpload(_) => "app.package_upload.status",
        LocalDaemonRequest::AbortAppPackageUpload(_) => "app.package_upload.abort",
        LocalDaemonRequest::GetAppInstallation(_) => "app.status",
        LocalDaemonRequest::GetAppInstallationJournal(_) => "app.journal",
        LocalDaemonRequest::GetAppWorker(_) => "app.worker.status",
        LocalDaemonRequest::ControlAppWorker(_) => "app.worker.control",
        LocalDaemonRequest::ListAppAutomations(_) => "app.automation.list",
        LocalDaemonRequest::ConfigureAppAutomation(_) => "app.automation.configure",
        LocalDaemonRequest::DisableAppAutomation(_) => "app.automation.disable",
        LocalDaemonRequest::InspectAppView(_) => "app.view.inspect",
        LocalDaemonRequest::InspectAppConfirmationInput(_) => "app.confirmation.inspect_input",
        LocalDaemonRequest::StartAppOAuth(_) => "app.oauth.start",
        LocalDaemonRequest::GetAppOAuthStatus(_) => "app.oauth.status",
        LocalDaemonRequest::CancelAppOAuth(_) => "app.oauth.cancel",
        LocalDaemonRequest::OpenAppView(_) => "app.view.open",
        LocalDaemonRequest::OpenUserAppView(_) => "app.user_view.open",
        LocalDaemonRequest::ListUserAppViews(_) => "app.user_view.list",
        LocalDaemonRequest::CloseUserAppView(_) => "app.user_view.close",
        LocalDaemonRequest::ClientAppView(_) => "app.client_view",
        LocalDaemonRequest::GetUserAppViewFrontend(_) => "app.user_view.frontend",
        LocalDaemonRequest::CallUserAppView(_) => "app.user_view.call",
        LocalDaemonRequest::SubscribeUserAppViews(_) => "app.user_view.subscribe",
        LocalDaemonRequest::AppViewPrepareReady(_) => "app.user_view.prepare_ready",
        LocalDaemonRequest::GetAppViewOperation(_) => "app.user_view.operation.get",
        LocalDaemonRequest::AnswerUserDomainInteraction(_) => "app.user_view.answer",

        LocalDaemonRequest::SetAppViewPanel(_) => "app.view.panel",
        LocalDaemonRequest::UninstallApp(_) => "app.uninstall",
        LocalDaemonRequest::RestoreAppDataSnapshot(_) => "app.snapshot.restore",
        LocalDaemonRequest::GetAppLogs(_) => "app.logs",
        LocalDaemonRequest::CreateAppInboxRoute(_) => "app.inbox.route.create",
        LocalDaemonRequest::RemoveAppInboxRoute(_) => "app.inbox.route.remove",
        LocalDaemonRequest::SetAppInboxRoutePaused(_) => "app.inbox.route.pause",
        LocalDaemonRequest::PauseAppAutomation(_) => "app.automation.pause",
        LocalDaemonRequest::ListAppInboxRoutes(_) => "app.inbox.route.list",
        LocalDaemonRequest::GrantAppConnection(_) => "app.connection.grant",
        LocalDaemonRequest::GetAppSet(_) => "app.set",
        LocalDaemonRequest::PreviewDeploymentApps(_) => "app.deployment.preview",
        LocalDaemonRequest::PrepareDeploymentApps(_) => "app.deployment.prepare",
        LocalDaemonRequest::RevokeAppConnection(_) => "app.connection.revoke",
        LocalDaemonRequest::ListAppConnections(_) => "app.connection.list",
        LocalDaemonRequest::GrantAppAccount(_) => "app.account.grant",
        LocalDaemonRequest::RevokeAppAccount(_) => "app.account.revoke",
        LocalDaemonRequest::ListAppAccounts(_) => "app.account.list",
        LocalDaemonRequest::ListAppAgentRules(_) => "app.agent_rule.list",
        LocalDaemonRequest::SetAppAgentRule(_) => "app.agent_rule.set",
        LocalDaemonRequest::ListAppAgentPermissions(_) => "app.agent_permission.list",
        LocalDaemonRequest::RevokeAppAgentPermission(_) => "app.agent_permission.revoke",
        LocalDaemonRequest::SetAppAgentPermission(_) => "app.agent_permission.set",
        LocalDaemonRequest::TestAppInboxRoute(_) => "app.inbox.route.test",
        LocalDaemonRequest::GrantAppFile(_) => "app.file.grant",
        LocalDaemonRequest::OpenAppExternalFiles(_) => "app.file.open_external",
        LocalDaemonRequest::SaveAppFileExport(_) => "app.file.save",
        LocalDaemonRequest::RevokeAppFileGrants(_) => "app.file.revoke",
        LocalDaemonRequest::ListAppFolderGrants(_) => "app.folder.list",
        LocalDaemonRequest::GrantAppFolder(_) => "app.folder.grant",
        LocalDaemonRequest::DeclineAppFolderRequest(_) => "app.folder.decline",
        LocalDaemonRequest::RevokeAppFolderGrant(_) => "app.folder.revoke",
        LocalDaemonRequest::AcceptAppHostAction(_) => "app.host.accept",
        LocalDaemonRequest::CreateSession(_) => "session.create",
        LocalDaemonRequest::GetProjectEnvironment(_) => "project.environment.get",
        LocalDaemonRequest::SaveProjectEnvironment(_) => "project.environment.save",
        LocalDaemonRequest::SetProjectEnvironmentSecret(_) => "project.environment.secret.set",
        LocalDaemonRequest::RunProjectEnvironmentSetup(_) => "project.environment.setup.run",
        LocalDaemonRequest::ImportProjectEnvironmentEntries(_) => "project.environment.import",
        LocalDaemonRequest::DraftProjectEnvironment(_) => "project.environment.draft",
        LocalDaemonRequest::CheckProjectEnvironment(_) => "project.environment.check",
        LocalDaemonRequest::ResolveEnvironmentProposal(_) => "project.environment.proposal.resolve",
        LocalDaemonRequest::RunRemoteProjectEnvironmentSetup(_) => {
            "project.environment.setup.run_remote"
        }
        LocalDaemonRequest::RemoteEnvironmentOperation(_) => "project.environment.operation.remote",
        LocalDaemonRequest::GetEnvironmentOperation(_) => "project.environment.operation.get",
        LocalDaemonRequest::CancelEnvironmentOperation(_) => "project.environment.operation.cancel",
        LocalDaemonRequest::ListProjects(_) => "project.list",
        LocalDaemonRequest::SetProjectPinned(_) => "project.pin",
        LocalDaemonRequest::CreateProject(_) => "project.create",
        LocalDaemonRequest::RenameProject(_) => "project.rename",
        LocalDaemonRequest::UpdateProjectWorkspaces(_) => "project.workspaces.update",
        LocalDaemonRequest::ArchiveProject(_) => "project.archive",
        LocalDaemonRequest::DeleteProject(_) => "project.delete",
        LocalDaemonRequest::RestoreProject(_) => "project.restore",
        LocalDaemonRequest::ListArchivedSessions(_) => "session.list_archived",
        LocalDaemonRequest::RestoreSession(_) => "session.restore",
        LocalDaemonRequest::LaunchProviderRun(_) => "provider_run.launch",
        LocalDaemonRequest::LaunchProviderRuns(_) => "provider_runs.launch",
        LocalDaemonRequest::UpdateProviderRunSelection(_) => "provider_run.selection.update",
        LocalDaemonRequest::ListSessionMembers(_) => "session.members.list",
        LocalDaemonRequest::CreateSessionInvite(_) => "session.invite.create",
        LocalDaemonRequest::JoinSessionInvite(_) => "session.invite.join",
        LocalDaemonRequest::RevokeSessionInvite(_) => "session.invite.revoke",
        LocalDaemonRequest::CreateWorkspaceLink(_) => "workspace_link.create",
        LocalDaemonRequest::ListWorkspaceLinks(_) => "workspace_link.list",
        LocalDaemonRequest::ShowWorkspaceLink(_) => "workspace_link.show",
        LocalDaemonRequest::AttachWorkspaceLink(_) => "workspace_link.attach",
        LocalDaemonRequest::DetachWorkspaceLink(_) => "workspace_link.detach",
        LocalDaemonRequest::GetWorkspaceLiveSyncStatus(_) => "workspace_live_sync.status",
        LocalDaemonRequest::SetWorkspaceLiveSyncMode(_) => "workspace_live_sync.mode",
        LocalDaemonRequest::ListSessions(_) => "session.list",
        LocalDaemonRequest::ResolveSession(_) => "session.resolve",
        LocalDaemonRequest::GetSessionState(_) => "session.state.get",
        LocalDaemonRequest::ListFinishedRoomWork(_) => "session.work.finished.list",
        LocalDaemonRequest::GetMachineRoomResources(_) => "machine.room_resources.get",
        LocalDaemonRequest::GetRoomEnvironmentState(_) => "environment.state.get",
        LocalDaemonRequest::PrepareBrowserImport(_) => "browser.import.prepare",
        LocalDaemonRequest::ApproveBrowserImport(_) => "browser.import.approve",
        LocalDaemonRequest::ClaimBrowserImportSource(_) => "browser.import.source.claim",
        LocalDaemonRequest::AuthorizeBrowserImportSource(_) => "browser.import.source.authorize",
        LocalDaemonRequest::CancelBrowserImport(_) => "browser.import.cancel",
        LocalDaemonRequest::GetRoomEnvironmentSlice(_) => "environment.slice.get",
        LocalDaemonRequest::GetRoomEnvironmentResourceInventory(_) => {
            "environment.resource_inventory.get"
        }
        LocalDaemonRequest::GetRoomEnvironmentTabAccessibility(_) => {
            "environment.tab.accessibility.get"
        }
        LocalDaemonRequest::BindRoomEnvironmentSlice(_) => "environment.slice.bind",
        LocalDaemonRequest::RoomTerminal(_) => "terminal.room",
        LocalDaemonRequest::KernelTerminal(_) => "terminal.kernel",
        LocalDaemonRequest::RoomBrowserArtifact(_) => "environment.browser.artifact",
        LocalDaemonRequest::CaptureRoomEnvironmentScreenshot(_) => "environment.screenshot.capture",
        LocalDaemonRequest::ReadRoomEnvironmentScreenshotChunk(_) => "environment.screenshot.read",
        LocalDaemonRequest::GetRoomEnvironmentEvents(_) => "environment.events.get",
        LocalDaemonRequest::ListRoomEnvironmentActionHistory(_) => "environment.history.list",
        LocalDaemonRequest::StartRoomEnvironment(_) => "environment.start",
        LocalDaemonRequest::StopRoomEnvironment(_) => "environment.stop",
        LocalDaemonRequest::RetryRoomEnvironment(_) => "environment.retry",
        LocalDaemonRequest::UpdateRoomEnvironmentViewport(_) => "environment.viewport.update",
        LocalDaemonRequest::UpdateRoomEnvironmentPointer(_) => "environment.pointer.update",
        LocalDaemonRequest::SetRoomBrowserBar(_) => "environment.browser_bar.set",
        LocalDaemonRequest::RequestRoomEnvironmentInputTakeover(_) => "environment.input.takeover",
        LocalDaemonRequest::ReleaseRoomEnvironmentInput(_) => "environment.input.release",
        LocalDaemonRequest::SubmitRoomEnvironmentAction(_) => "environment.action.submit",
        LocalDaemonRequest::SubmitRoomEnvironmentBrowserAction(_) => {
            "environment.browser_action.submit"
        }
        LocalDaemonRequest::ReadRoomEnvironmentClipboard(_) => "environment.clipboard.read",
        LocalDaemonRequest::CancelRoomEnvironmentAction(_) => "environment.action.cancel",
        LocalDaemonRequest::SearchMetaagentCommands(_) => "metaagent.command.search",
        LocalDaemonRequest::GetMetaagentTurnOverview(_) => "metaagent.turn.overview",
        LocalDaemonRequest::GetMetaagentTurnBlob(_) => "metaagent.turn.blob",
        LocalDaemonRequest::ListMetaagentEvents(_) => "metaagent.event.list",
        LocalDaemonRequest::ReadMetaagentEvent(_) => "metaagent.event.read",
        LocalDaemonRequest::AckMetaagentEvents(_) => "metaagent.event.ack",
        LocalDaemonRequest::UpdateMetaagentTask(_) => "metaagent.task.update",
        LocalDaemonRequest::PauseMetaagentTask(_) => "metaagent.task.pause",
        LocalDaemonRequest::ResumeMetaagentTask(_) => "metaagent.task.resume",
        LocalDaemonRequest::AbortMetaagentTask(_) => "metaagent.task.abort",
        LocalDaemonRequest::GetAgentReleaseNotes { .. } => "agent_release_notes.read",
        LocalDaemonRequest::ListComponentUpdates(_) => "component_updates.list",
        LocalDaemonRequest::SkipComponentUpdate(_) => "component_updates.skip",
        LocalDaemonRequest::ApplyComponentUpdate(_) => "component_updates.apply",
        LocalDaemonRequest::GetTerminalCommandCatalog(_) => "terminal.command_catalog.get",
        LocalDaemonRequest::GetProviderCatalog(_) => "provider.catalog.get",
        LocalDaemonRequest::GetClientCatalogSnapshot(_) => "client.catalog_snapshot.get",
        LocalDaemonRequest::WatchKernelResources(_) => "kernel_resources.watch",
        LocalDaemonRequest::RegisterUiSurface(_) => "ui_surface.register",
        LocalDaemonRequest::UpdateUiState(_) => "ui_surface.update_state",
        LocalDaemonRequest::AnswerUiAction(_) => "ui_surface.answer",
        LocalDaemonRequest::UnregisterUiSurface(_) => "ui_surface.unregister",
        LocalDaemonRequest::GetClientCatalogRevisions(_) => "client.catalog_revisions.get",
        LocalDaemonRequest::GetProviderCommandCatalogs(_) => "provider.command_catalogs.get",
        LocalDaemonRequest::GetProviderUsageSnapshot(_) => "provider_account.usage_snapshot.get",
        LocalDaemonRequest::GetAgentUsageSnapshot(_) => "agent.usage_snapshot.get",
        LocalDaemonRequest::SetUsageAlert(_) => "usage_alert.set",
        LocalDaemonRequest::ListProviderAccountProfiles(_) => "provider_account.list",
        LocalDaemonRequest::GetProviderAccountProfile(_) => "provider_account.get",
        LocalDaemonRequest::CreateProviderAccountProfile(_) => "provider_account.create",
        LocalDaemonRequest::LinkProviderAccountProfile(_) => "provider_account.link",
        LocalDaemonRequest::ImportNativeProviderAccountProfile(_) => {
            "provider_account.native.import"
        }
        LocalDaemonRequest::RenameProviderAccountProfile(_) => "provider_account.rename",
        LocalDaemonRequest::SetDefaultProviderAccountProfile(_) => "provider_account.default.set",
        LocalDaemonRequest::RefreshProviderAccountProfile(_) => "provider_account.refresh",
        LocalDaemonRequest::RemoveProviderAccountProfile(_) => "provider_account.remove",
        LocalDaemonRequest::DeleteProviderAccountProfileData(_) => "provider_account.data.delete",
        LocalDaemonRequest::InstallMcpServer(_) => "mcp.install",
        LocalDaemonRequest::UpdateMcpServer(_) => "mcp.update",
        LocalDaemonRequest::UninstallMcpServer(_) => "mcp.uninstall",
        LocalDaemonRequest::ImportMcpServers(_) => "mcp.import",
        LocalDaemonRequest::ImportProviderCapabilities(_) => "extension.import.providers",
        LocalDaemonRequest::GetMcpServer(_) => "mcp.get",
        LocalDaemonRequest::ListMcpServers(_) => "mcp.list",
        LocalDaemonRequest::RegisterEnvironment(_) => "env.register",
        LocalDaemonRequest::RemoveEnvironment(_) => "env.remove",
        LocalDaemonRequest::GetEnvironment(_) => "env.get",
        LocalDaemonRequest::ListEnvironments(_) => "env.list",
        LocalDaemonRequest::ValidateScript(_) => "script.validate",
        LocalDaemonRequest::RegisterScript(_) => "script.register",
        LocalDaemonRequest::RemoveScript(_) => "script.remove",
        LocalDaemonRequest::GetScript(_) => "script.get",
        LocalDaemonRequest::ListScripts(_) => "script.list",

        LocalDaemonRequest::SkillsV2(_) => "skills.v2",
        LocalDaemonRequest::RelayStatus(_) => "relay.status",
        LocalDaemonRequest::ConfigureRelay(_) => "relay.configure",
        LocalDaemonRequest::SetMachineName(_) => "machine.set_name",
        LocalDaemonRequest::CloudRelayStatus(_) => "cloud_relay.status",
        LocalDaemonRequest::StartCloudRelayLogin(_) => "cloud_relay.login.start",
        LocalDaemonRequest::PollCloudRelayLogin(_) => "cloud_relay.login.poll",
        LocalDaemonRequest::ApproveCloudRelayLogin(_) => "cloud_relay.login.approve",
        LocalDaemonRequest::ListCloudRelayLoginApprovals(_) => "cloud_relay.login.approvals.list",
        LocalDaemonRequest::LogoutCloudRelay(_) => "cloud_relay.logout",
        LocalDaemonRequest::ConnectCloudRelay(_) => "cloud_relay.connect",
        LocalDaemonRequest::IssueCloudRelayClientToken(_) => "cloud_relay.client_token.issue",
        LocalDaemonRequest::ResolveKernelClientConnection(_) => "kernel.client_connection.resolve",
        LocalDaemonRequest::GetUserConfig(_) => "config.get",
        LocalDaemonRequest::GetUserConfigSchema(_) => "config.schema",
        LocalDaemonRequest::ListPromptSettings(_) => "prompt_settings.list",
        LocalDaemonRequest::GetPromptSetting(_) => "prompt_settings.get",
        LocalDaemonRequest::UpdatePromptSetting(_) => "prompt_settings.update",
        LocalDaemonRequest::PreviewPromptSetting(_) => "prompt_settings.preview",
        LocalDaemonRequest::ResetPromptSetting(_) => "prompt_settings.reset",
        LocalDaemonRequest::ResetAllPromptSettings(_) => "prompt_settings.reset_all",
        LocalDaemonRequest::SetUserConfigValue(_) => "config.set",
        LocalDaemonRequest::UnsetUserConfigValue(_) => "config.unset",
        LocalDaemonRequest::OwnerVault(_) => "vault.owner",
        LocalDaemonRequest::Assistants(_) => "assistants",
        LocalDaemonRequest::SetCredentialSecret(_) => "credential.secret.set",
        LocalDaemonRequest::DeleteCredentialSecret(_) => "credential.secret.delete",
        LocalDaemonRequest::SetProviderAccountCredential(_) => "provider_account.credential.set",
        LocalDaemonRequest::CopyProviderAccountToKernel(_) => "provider_account.copy",
        LocalDaemonRequest::CopyVaultEntryToKernel(_) => "vault.entry.copy",
        LocalDaemonRequest::ListProviderAccountCopyOffers(_) => "provider_account.copy_offers",
        LocalDaemonRequest::CopyProviderAccountFromKernel(_) => "provider_account.copy_from",
        LocalDaemonRequest::GetCredentialVaultStatus(_) => "credential_vault.status",
        LocalDaemonRequest::LockCredentialVault(_) => "credential_vault.lock",
        LocalDaemonRequest::UnlockCredentialVault(_) => "credential_vault.unlock",
        LocalDaemonRequest::CreateCredentialVault(_) => "credential_vault.create",
        LocalDaemonRequest::SealCredentialVaultKey(_) => "credential_vault.seal_key",
        LocalDaemonRequest::SetCredentialVaultUnlockAtStart(_) => {
            "credential_vault.set_unlock_at_start"
        }
        LocalDaemonRequest::ManageCredentialVault(_) => "credential_vault.manage",
        LocalDaemonRequest::RegisterCredential(_) => "credential.register",
        LocalDaemonRequest::UpsertCredential(_) => "credential.upsert",
        LocalDaemonRequest::RemoveCredential(_) => "credential.remove",
        LocalDaemonRequest::GetCredential(_) => "credential.get",
        LocalDaemonRequest::ListCredentials(_) => "credential.list",
        LocalDaemonRequest::RegisterConnector(_) => "connector.register",
        LocalDaemonRequest::UpsertConnector(_) => "connector.upsert",
        LocalDaemonRequest::RegisterConnectorAdapter(_) => "connector.adapter.register",
        LocalDaemonRequest::RemoveConnectorAdapter(_) => "connector.adapter.remove",
        LocalDaemonRequest::GetConnectorAdapter(_) => "connector.adapter.get",
        LocalDaemonRequest::ListConnectorAdapters(_) => "connector.adapter.list",
        LocalDaemonRequest::RemoveConnector(_) => "connector.remove",
        LocalDaemonRequest::GetConnector(_) => "connector.get",
        LocalDaemonRequest::ListConnectors(_) => "connector.list",
        LocalDaemonRequest::TestConnector(_) => "connector.test",
        LocalDaemonRequest::ListSlices(_) => "slice.list",
        LocalDaemonRequest::CreateSlice(_) => "slice.create",
        LocalDaemonRequest::GetSlice(_) => "slice.get",
        LocalDaemonRequest::StartSlice(_) => "slice.start",
        LocalDaemonRequest::StopSlice(_) => "slice.stop",
        LocalDaemonRequest::DeleteSlice(_) => "slice.delete",
        LocalDaemonRequest::ImportSliceProviderAuth(_) => "slice.auth.import",
        LocalDaemonRequest::RemoveSliceProviderAuth(_) => "slice.auth.remove",
        LocalDaemonRequest::StartSliceProviderLogin(_) => "slice.auth.login",
        LocalDaemonRequest::GetSliceDisplayEndpoint(_) => "slice.display_endpoint.get",
        LocalDaemonRequest::GetSliceLogs(_) => "slice.logs.get",
        LocalDaemonRequest::ListSliceAudit(_) => "slice.audit.list",
        LocalDaemonRequest::SaveSliceState(_) => "slice.state.save",
        LocalDaemonRequest::GetSliceStateStatus(_) => "slice.state.status",
        LocalDaemonRequest::ResetSliceState(_) => "slice.state.reset",
        LocalDaemonRequest::CreateSliceBackup(_) => "slice.backup.create",
        LocalDaemonRequest::RestoreSliceBackup(_) => "slice.backup.restore",
        LocalDaemonRequest::ListRemoteMachines(_) => "remote_machine.list",
        LocalDaemonRequest::ListRemoteMachineKernels(_) => "remote_machine.kernel.list",
        LocalDaemonRequest::QueryFreshRemoteMachineKernels(_) => {
            "remote_machine.kernel.query_fresh"
        }
        LocalDaemonRequest::ListRoomListSessions(_) => "room_list.sessions.list",
        LocalDaemonRequest::GetRoomListSnapshot(_) => "room_list.public_snapshot.get",
        LocalDaemonRequest::OwnerView(_) => "owner_view",
        LocalDaemonRequest::GetPaneFeed(_) => "pane_feed.get",
        LocalDaemonRequest::ReportPaneSettings(_) => "pane_feed.report_settings",
        LocalDaemonRequest::GetPersonInbox(_) => "person_inbox.get",
        LocalDaemonRequest::ListInboxCards(_) => "person_inbox.list_cards",
        LocalDaemonRequest::SetInboxCardState(_) => "person_inbox.set_card_state",
        LocalDaemonRequest::SetInboxMute(_) => "person_inbox.set_mute",
        LocalDaemonRequest::SetAppNotificationRule(_) => "person_inbox.set_app_rule",
        // The command cache keeps the replies off the disk by this type.
        LocalDaemonRequest::PersonContacts(_) => "person_contacts",
        LocalDaemonRequest::SyncPersonDoc(_) => "person_doc.sync",
        LocalDaemonRequest::ReadPersonAsset(_) => "person_doc.asset_read",
        LocalDaemonRequest::WritePersonAsset(_) => "person_doc.asset_write",
        LocalDaemonRequest::ReadLocalUiState(_) => "local_ui_state.read",
        LocalDaemonRequest::SaveLocalUiState(_) => "local_ui_state.save",
        LocalDaemonRequest::ListNotificationSubscriptions(_) => "notification_subscriptions.list",
        LocalDaemonRequest::UpdateNotificationSubscription(_) => {
            "notification_subscriptions.update"
        }
        LocalDaemonRequest::RemoveNotificationSubscription(_) => {
            "notification_subscriptions.remove"
        }
        LocalDaemonRequest::TestNotificationSubscription(_) => "notification_subscriptions.test",
        LocalDaemonRequest::ReadNotificationTrace(_) => "notification_subscriptions.trace",
        LocalDaemonRequest::ListExternalProviderSessions(_) => "external_provider_session.list",
        LocalDaemonRequest::RefreshExternalProviderSessions(_) => {
            "external_provider_session.refresh"
        }
        LocalDaemonRequest::ImportExternalProviderSession(_) => {
            "external_provider_session.import_session"
        }
        LocalDaemonRequest::ImportExternalProviderAgent(_) => {
            "external_provider_session.import_agent"
        }
        LocalDaemonRequest::SearchWorkspaceDirectories(_) => "workspace.directory.search",
        LocalDaemonRequest::CreateWorkspaceDirectory(_) => "workspace.directory.create",
        LocalDaemonRequest::ListWorkspaceWorktrees(_) => "workspace.worktree.list",
        LocalDaemonRequest::CreateWorkspaceWorktree(_) => "workspace.worktree.create",
        LocalDaemonRequest::DeleteWorkspaceWorktree(_) => "workspace.worktree.delete",
        LocalDaemonRequest::GetWorkspaceGitOverview(_) => "workspace.git.overview",
        LocalDaemonRequest::ListWorkspaceFiles(_) => "workspace.files.list",
        LocalDaemonRequest::GetWorkspaceFileContent(_) => "workspace.file.content",
        LocalDaemonRequest::RunAgentUtility(_) => "agent.utility.run",
        LocalDaemonRequest::GenerateWorkspaceCommitMessage(_) => {
            "workspace.commit_message.generate"
        }
        LocalDaemonRequest::CommitWorkspaceChanges(_) => "workspace.git.commit",
        LocalDaemonRequest::ApproveRemoteMachine(_) => "remote_machine.approve",
        LocalDaemonRequest::ForgetRemoteMachine(_) => "remote_machine.forget",
        LocalDaemonRequest::CreatePairingInvite(_) => "pairing_invite.create",
        LocalDaemonRequest::JoinPairingInvite(_) => "pairing_invite.join",
        LocalDaemonRequest::CreateTerminalPairingLink(_) => "terminal_pairing_link.create",
        LocalDaemonRequest::JoinTerminalPairingLink(_) => "terminal_pairing_link.join",
        LocalDaemonRequest::ListTerminals(_) => "terminal.list",
        LocalDaemonRequest::ListPairedClients(_) => "paired_client.list",
        LocalDaemonRequest::RecordPairedClient(_) => "paired_client.record",
        LocalDaemonRequest::RevokePairedClient(_) => "paired_client.revoke",
        LocalDaemonRequest::RelayIssuerStatus(_) => "relay_issuer.status",
        LocalDaemonRequest::ConfigureRelayIssuer(_) => "relay_issuer.configure",
        LocalDaemonRequest::IssueRelayClientToken(_) => "relay_issuer.client_token.issue",
        LocalDaemonRequest::GetProviderAuthStatus(_) => "provider.auth_status.get",
        LocalDaemonRequest::StartProviderLogin(_) => "provider.login.start",
        LocalDaemonRequest::GetProviderLoginStatus(_) => "provider.login.status",
        LocalDaemonRequest::SendProviderLoginInput(_) => "provider.login.input",
        LocalDaemonRequest::SendProviderLoginVaultEntry(_) => "provider.login.vault_entry",
        LocalDaemonRequest::CancelProviderLogin(_) => "provider.login.cancel",
        LocalDaemonRequest::LogoutProvider(_) => "provider.logout",
        LocalDaemonRequest::StopSessionProcesses(_) => "session_process.stop",
        LocalDaemonRequest::StartSessionProcessNow(_) => "session_process.start_now",
        LocalDaemonRequest::RunSessionProcessRemotely(_) => "session_process.run_remotely",
        LocalDaemonRequest::GetRemoteJobPolicy(_) => "remote_jobs.policy.get",
        LocalDaemonRequest::SetRemoteJobPolicy(_) => "remote_jobs.policy.set",
        LocalDaemonRequest::ListProviderProcesses(_) => "provider_process.list",
        LocalDaemonRequest::TeardownProviderProcesses(_) => "provider_process.teardown",
        LocalDaemonRequest::QueryRecall(_) => "recall.query",
        LocalDaemonRequest::SearchRecall(_) => "recall.search",
        LocalDaemonRequest::SemanticSearchRecall(_) => "recall.semantic_search",
        LocalDaemonRequest::GetPromptInputHistory(_) => "prompt_input_history.get",
        LocalDaemonRequest::RecordPromptInputHistory(_) => "prompt_input_history.record",
        LocalDaemonRequest::PollRuntimeNotices(_) => "runtime_notice.poll",
        LocalDaemonRequest::RespondToInteraction(_) => "interaction.respond",
        LocalDaemonRequest::RespondToHandoff(_) => "interaction.handoff",
        LocalDaemonRequest::ArmDeploymentCredentialEnrollment(_) => "credential_enrollment.arm",
        LocalDaemonRequest::RequestCredentialEnrollmentInteraction(_) => {
            "credential_enrollment.interaction.request"
        }
        LocalDaemonRequest::RequestNativeProviderTurnInteraction(_) => {
            "native_provider.interaction.request"
        }
        LocalDaemonRequest::NativeProviderServer(_) => "native_provider.server",
        LocalDaemonRequest::CompletePrompt(_) => "prompt.complete",
        LocalDaemonRequest::CreateAgentTrigger(_) => "agent_trigger.create",
        LocalDaemonRequest::UpdateAgentTrigger(_) => "agent_trigger.update",
        LocalDaemonRequest::DeleteAgentTrigger(_) => "agent_trigger.delete",
        LocalDaemonRequest::InvokeAgentTrigger(_) => "agent_trigger.invoke",
        LocalDaemonRequest::ResendTriggerDelivery(_) => "agent_trigger.resend_delivery",
        LocalDaemonRequest::ReadAgentVisitorAccess(_) => "agent_trigger.visitor_access",
        LocalDaemonRequest::OpenAgentTriggerVisitor(_) => "agent_trigger.open_visitor",
        LocalDaemonRequest::ReadAgentTriggerPicture(_) => "agent_trigger.image",
        LocalDaemonRequest::ReadAgentTriggerTranscript(_) => "agent_trigger.transcript",
        LocalDaemonRequest::ReadAgentTriggerReply(_) => "agent_trigger.reply",
        LocalDaemonRequest::ReadAgentTriggerHttpOptions(_) => "agent_trigger.http_options",
        LocalDaemonRequest::UpdateSessionConfig(_) => "session.config.update",
        LocalDaemonRequest::UpdateAgentConfig(_) => "agent.config.update",
        LocalDaemonRequest::UpdateAgentSubstitutes(_) => "agent.substitutes.update",
        LocalDaemonRequest::PumpTerminalOutput(_) => "terminal.output.poll",
        LocalDaemonRequest::AppendNativeProviderOutput(_) => "terminal.output.append_native",
        LocalDaemonRequest::AppendNativeProviderOutputBatch(_) => {
            "terminal.output.append_native_batch"
        }
        LocalDaemonRequest::RunCommand(_) => "command.run",
        LocalDaemonRequest::ReadDirectoryTree(_) => "capability.dir.tree",
        LocalDaemonRequest::ReadFile(_) => "capability.file.read",
        LocalDaemonRequest::EditFile(_) => "capability.file.edit",
        LocalDaemonRequest::InspectGit(_) => "capability.git.inspect",
        LocalDaemonRequest::CaptureScreenshot(_) => "capability.screenshot.capture",
        LocalDaemonRequest::StoreTransferredFile(_) => "capability.file.store_transferred",
        LocalDaemonRequest::AliasSession(_) => "session.alias",
        LocalDaemonRequest::SuggestSessionAlias(_) => "session.alias.suggest",
        LocalDaemonRequest::RetryRoomSetup(_) => "session.setup.retry",
        LocalDaemonRequest::DismissRoomSetup(_) => "session.setup.dismiss",
        LocalDaemonRequest::SetAgentDeadline(_) => "agent.deadline.set",
        LocalDaemonRequest::GetAgentSettings(_) => "agent.settings.read",
        LocalDaemonRequest::GetAgentDeadline(_) => "agent.deadline.get",
        LocalDaemonRequest::ListDescendants(_) => "agent.descendants.list",
        LocalDaemonRequest::AliasAgent(_) => "agent.alias",
        LocalDaemonRequest::UpdateAgentProfile(_)
        | LocalDaemonRequest::UpdateAgentProfileAtTurnEnd(_) => "agent.profile.update",
        LocalDaemonRequest::SpawnAgent(_) => "agent.spawn",
        LocalDaemonRequest::SpawnAgents(_) => "agents.spawn",
        LocalDaemonRequest::UndoTurn(_) => "turn.undo",
        LocalDaemonRequest::ForkAgent(_) => "agent.fork",
        LocalDaemonRequest::MoveAgentToRemote(_) => "agent.move_remote",
        LocalDaemonRequest::MoveAgentToLocal(_) => "agent.move_local",
        LocalDaemonRequest::HideAgent(_) => "agent.hide",
        LocalDaemonRequest::HideSubAgents(_) => "agent.sub_agents.hide",
        LocalDaemonRequest::SetAgentParent(_) => "agent.parent.set",
        LocalDaemonRequest::DestroyAgent(_) => "agent.destroy",
        LocalDaemonRequest::DeleteFinishedAgents(_) => "agent.delete_finished",
        LocalDaemonRequest::GrantAgentExtension(_) => "agent.extension.grant",
        LocalDaemonRequest::RevokeAgentExtension(_) => "agent.extension.revoke",
        LocalDaemonRequest::SyncRemoteExtensionManifest(_) => "agent.extension.manifest_sync",
        LocalDaemonRequest::ListHomeExtensionAudit(_) => "agent.extension.audit",
        LocalDaemonRequest::ListAgents(_) => "agent.list",
        LocalDaemonRequest::RegisterWorkflowNotificationSource(_) => {
            "workflow.notifications.register"
        }
        LocalDaemonRequest::AttachWorkflowNotification(_) => "workflow.notifications.attach",
        LocalDaemonRequest::DetachWorkflowNotification(_) => "workflow.notifications.detach",
        LocalDaemonRequest::ListWorkflowNotifications(_) => "workflow.notifications.list",
        LocalDaemonRequest::Watcher(_) => "notification.watcher",
        LocalDaemonRequest::CreateWorkflow(_) => "workflow.create",
        LocalDaemonRequest::CreateAgentWorkflow(_) => "workflow.create_from_agent",
        LocalDaemonRequest::ValidateWorkflowCode(_) => "workflow_code.validate",
        LocalDaemonRequest::ApplyWorkflowCode(_) => "workflow_code.apply",
        LocalDaemonRequest::ApplyWorkflowCodeArtifact(_) => "workflow_code_artifact.apply",
        LocalDaemonRequest::RunWorkflowCode(_) => "workflow_code.run",
        LocalDaemonRequest::RunWorkflowCodeArtifact(_) => "workflow_code_artifact.run",
        LocalDaemonRequest::ListWorkflowRegistry(_) => "workflow_registry.list",
        LocalDaemonRequest::GetWorkflowRegistryEntry(_) => "workflow_registry.get",
        LocalDaemonRequest::AddWorkflowRegistryEntry(_) => "workflow_registry.add",
        LocalDaemonRequest::AddWorkflowRegistryEntryFromWorkflow(_) => {
            "workflow_registry.add_from_workflow"
        }
        LocalDaemonRequest::DeleteWorkflowRegistryEntry(_) => "workflow_registry.delete",
        LocalDaemonRequest::LoadWorkflowRegistryEntry(_) => "workflow_registry.load",
        LocalDaemonRequest::RunWorkflowRegistryEntry(_) => "workflow_registry.run",
        LocalDaemonRequest::CreateWorkflowCodeArtifact(_) => "workflow_code_artifact.create",
        LocalDaemonRequest::UpdateWorkflowCodeArtifact(_) => "workflow_code_artifact.update",
        LocalDaemonRequest::BindWorkflowCodeSource(_) => "workflow_code_source.bind",
        LocalDaemonRequest::RebuildWorkflowCodeSource(_) => "workflow_code_source.rebuild",
        LocalDaemonRequest::UpdateWorkflowCodeSourceFromWorkflow(_) => {
            "workflow_code_source.update_from_workflow"
        }
        LocalDaemonRequest::GetWorkflowCodeArtifact(_) => "workflow_code_artifact.get",
        LocalDaemonRequest::ListWorkflowCodeArtifacts(_) => "workflow_code_artifact.list",
        LocalDaemonRequest::DeleteWorkflowCodeArtifact(_) => "workflow_code_artifact.delete",
        LocalDaemonRequest::ExportWorkflowCodeArtifact(_) => "workflow_code_artifact.export",
        LocalDaemonRequest::ImportWorkflowCodeArtifact(_) => "workflow_code_artifact.import",
        LocalDaemonRequest::ExportWorkflowCodePackage(_) => "workflow_code_package.export",
        LocalDaemonRequest::ImportWorkflowCodePackage(_) => "workflow_code_package.import",
        LocalDaemonRequest::ExportWorkflowCodeSource(_) => "workflow_code_source.export",
        LocalDaemonRequest::ApplyWorkflowDesignOp(_) => "workflow_design.apply_op",
        LocalDaemonRequest::AliasWorkflow(_) => "workflow.alias",
        LocalDaemonRequest::SetWorkflowResponsible(_) => "workflow.set_responsible",
        LocalDaemonRequest::ClearWorkflowRunAttention(_) => "workflow_run.clear_attention",
        LocalDaemonRequest::ListWorkflows(_) => "workflow.list",
        LocalDaemonRequest::ResolveWorkflow(_) => "workflow.resolve",
        LocalDaemonRequest::CreateWorkflowPublication(_) => "workflow_publication.create",
        LocalDaemonRequest::ListWorkflowPublications(_) => "workflow_publication.list",
        LocalDaemonRequest::GetWorkflowPublication(_) => "workflow_publication.get",
        LocalDaemonRequest::ExportWorkflowPublicationPackage(_) => {
            "workflow_publication.package.export"
        }
        LocalDaemonRequest::DisableWorkflowPublication(_) => "workflow_publication.disable",
        LocalDaemonRequest::GetEventGeneratorCatalogLanding(_) => "event_catalog.landing",
        LocalDaemonRequest::SearchEventGeneratorCatalog(_) => "event_catalog.search",
        LocalDaemonRequest::BrowseEventGeneratorCategory(_) => "event_catalog.category.browse",
        LocalDaemonRequest::GetEventGeneratorDetail(_) => "event_catalog.generator.get",
        LocalDaemonRequest::BrowseEventGeneratorEvents(_) => "event_catalog.events.browse",
        LocalDaemonRequest::StartEventGeneratorAuthorization(_) => {
            "event_generator.authorization.start"
        }
        LocalDaemonRequest::ListEventGeneratorResources(_) => "event_generator.resources.list",
        LocalDaemonRequest::ListEventConnections(_) => "event_connection.list",
        LocalDaemonRequest::GetEventConnection(_) => "event_connection.get",
        LocalDaemonRequest::InstallEventConnection(_) => "event_connection.install",
        LocalDaemonRequest::ObserveEventConnectionAuthorization(_) => {
            "event_connection.authorization.observe"
        }
        LocalDaemonRequest::RefreshEventConnection(_) => "event_connection.refresh",
        LocalDaemonRequest::TestEventConnection(_) => "event_connection.test",
        LocalDaemonRequest::ListEventConnectionEvents(_) => "event_connection.events.list",
        LocalDaemonRequest::ReplayEventConnectionEvent(_) => "event_connection.events.replay",
        LocalDaemonRequest::ReconnectEventConnection(_) => "event_connection.reconnect",
        LocalDaemonRequest::ListEventConnectionResources(_) => "event_connection.resources.list",
        LocalDaemonRequest::ListEventConnectionDependencies(_) => {
            "event_connection.dependencies.list"
        }
        LocalDaemonRequest::RemoveEventConnection(_) => "event_connection.remove",
        LocalDaemonRequest::GetEventDeliveryStatus(_) => "event_delivery.status",
        LocalDaemonRequest::ControlWorkflowPublicationRuntime(_) => {
            "workflow_publication.runtime.control"
        }
        LocalDaemonRequest::BindWorkflowPublicationDeployment(_) => {
            "workflow_publication.deployment.bind"
        }
        LocalDaemonRequest::RegisterWorkflowPublicationEndpoint(_) => {
            "workflow_publication.endpoint.register"
        }
        LocalDaemonRequest::MaterializeWorkflowPublication(_) => "workflow_publication.materialize",
        LocalDaemonRequest::ActivateWorkflowPublicationRuntime(_) => {
            "workflow_publication.runtime.activate"
        }
        LocalDaemonRequest::CreateWorkflowEndpoint(_) => "workflow_endpoint.create",
        LocalDaemonRequest::AliasWorkflowEndpoint(_) => "workflow_endpoint.alias",
        LocalDaemonRequest::BindWorkflowEndpoint(_) => "workflow_endpoint.bind",
        LocalDaemonRequest::AddWorkflowNode(_) => "workflow_node.add",
        LocalDaemonRequest::RemoveWorkflowNode(_) => "workflow_node.remove",
        LocalDaemonRequest::UpdateWorkflowNodeInstructions(_) => {
            "workflow_node.instructions.update"
        }
        LocalDaemonRequest::SetWorkflowNodeCanCompleteRun(_) => {
            "workflow_node.can_complete_run.set"
        }
        LocalDaemonRequest::SetWorkflowNodeCanEmitIntermediateOutput(_) => {
            "workflow_node.can_emit_intermediate_output.set"
        }
        LocalDaemonRequest::SetWorkflowNodeWaitForAllInputs(_) => {
            "workflow_node.wait_for_all_inputs.set"
        }
        LocalDaemonRequest::SetWorkflowNodeIntermediateOutputSchema(_) => {
            "workflow_node.intermediate_output_schema.set"
        }
        LocalDaemonRequest::SetWorkflowNodeMaxTurns(_) => "workflow_node.max_turns.set",
        LocalDaemonRequest::AddWorkflowEdge(_) => "workflow_edge.add",
        LocalDaemonRequest::RemoveWorkflowEdge(_) => "workflow_edge.remove",
        LocalDaemonRequest::UpdateWorkflowCanvasLayout(_) => "workflow_canvas.layout.update",
        LocalDaemonRequest::SetWorkflowRunOutputSchema(_) => "workflow.run_output_schema.set",
        LocalDaemonRequest::SetWorkflowFlushContext(_) => "workflow.flush_context.set",
        LocalDaemonRequest::WorkflowGate(_) => "workflow.gate",
        LocalDaemonRequest::InvokeWorkflowEndpoint(_) => "workflow_prompt.enqueue",
        LocalDaemonRequest::ListWorkflowRuns(_) => "workflow_run.list",
        LocalDaemonRequest::GetWorkflowRun(_) => "workflow_run.get",
        LocalDaemonRequest::AckWorkflowTurn(_) => "workflow_turn.ack",
        LocalDaemonRequest::ValidateWorkflowHandoff(_) => "workflow_handoff.validate",
        LocalDaemonRequest::CancelWorkflowRun(_) => "workflow_run.cancel",
        LocalDaemonRequest::ControlRoomWorkflowRuns(_) => "room_workflow_runs.control",
        LocalDaemonRequest::PauseWorkflowRun(_) => "workflow_run.pause",
        LocalDaemonRequest::ResumeWorkflowRun(_) => "workflow_run.resume",
        LocalDaemonRequest::ListWorkflowPromptQueues(_) => "workflow_prompt_queue.list",
        LocalDaemonRequest::CreateWorkflowPromptQueue(_) => "workflow_prompt_queue.create",
        LocalDaemonRequest::UpdateWorkflowPromptQueue(_) => "workflow_prompt_queue.update",
        LocalDaemonRequest::RemoveWorkflowPromptQueue(_) => "workflow_prompt_queue.remove",
        LocalDaemonRequest::ListQueuedWorkflowPrompts(_) => "workflow_queued_prompt.list",
        LocalDaemonRequest::UpdateQueuedWorkflowPrompt(_) => "workflow_queued_prompt.update",
        LocalDaemonRequest::RemoveQueuedWorkflowPrompt(_) => "workflow_queued_prompt.remove",
        LocalDaemonRequest::ClearWorkflowPromptQueue(_) => "workflow_prompt_queue.clear",
        LocalDaemonRequest::CreateWorkflowWatchdog(_) => "workflow_watchdog.create",
        LocalDaemonRequest::RemoveWorkflowWatchdog(_) => "workflow_watchdog.remove",
        LocalDaemonRequest::SetWorkflowWatchdogEnabled(_) => "workflow_watchdog.enabled.set",
        LocalDaemonRequest::ListWorkflowWatchdogs(_) => "workflow_watchdog.list",
        LocalDaemonRequest::CreateWorkflowSchedule(_) => "workflow_schedule.create",
        LocalDaemonRequest::RemoveWorkflowSchedule(_) => "workflow_schedule.remove",
        LocalDaemonRequest::SetWorkflowScheduleEnabled(_) => "workflow_schedule.enabled.set",
        LocalDaemonRequest::ListWorkflowSchedules(_) => "workflow_schedule.list",
        LocalDaemonRequest::PreviewWorkflowSchedule(_) => "workflow_schedule.preview",
        LocalDaemonRequest::AttachToSession(_)
        | LocalDaemonRequest::AttachSessionView(_)
        | LocalDaemonRequest::DetachFromSession(_)
        | LocalDaemonRequest::SubmitPrompt(_)
        | LocalDaemonRequest::SubmitPrompts(_)
        | LocalDaemonRequest::CancelActivePrompt(_)
        | LocalDaemonRequest::CancelAgentTask(_)
        | LocalDaemonRequest::CancelAgentWake(_)
        | LocalDaemonRequest::CancelAgentWait(_)
        | LocalDaemonRequest::SteerQueuedPrompt(_)
        | LocalDaemonRequest::SteerActivePrompt(_)
        | LocalDaemonRequest::CancelQueuedPrompt(_)
        | LocalDaemonRequest::UpdateQueuedPrompt(_)
        | LocalDaemonRequest::ResizeTerminal(_)
        | LocalDaemonRequest::SendTerminalInput(_)
        | LocalDaemonRequest::FocusAgent(_)
        | LocalDaemonRequest::AcknowledgeAgentOutputSeen(_)
        | LocalDaemonRequest::CycleAgentFocus(_)
        | LocalDaemonRequest::EndSession(_)
        | LocalDaemonRequest::DeleteSession(_)
        | LocalDaemonRequest::DeleteKernel(_)
        | LocalDaemonRequest::GetDaemonHealth(_)
        | LocalDaemonRequest::GetKernelResourceTelemetry(_)
        | LocalDaemonRequest::ExportDebugBundle(_)
        | LocalDaemonRequest::PreflightProviderAccountPortability(_)
        | LocalDaemonRequest::ObserveKernelRuntimeIdentity(_)
        | LocalDaemonRequest::StartManagedContextTransfer(_)
        | LocalDaemonRequest::GetManagedContextTransferStatus(_)
        | LocalDaemonRequest::GetManagedContextLaunchTarget(_)
        | LocalDaemonRequest::GetSessionUsage(_)
        | LocalDaemonRequest::GetSessionHistoryOutline(_)
        | LocalDaemonRequest::GetSessionHistoryBlobContent(_)
        | LocalDaemonRequest::GetSessionHistoryBlobContents(_)
        | LocalDaemonRequest::PeekAgentTranscript(_)
        | LocalDaemonRequest::ReadAgentTranscriptEntry(_)
        | LocalDaemonRequest::GetProviderRun(_) => unreachable!("handled by metadata matcher"),
    }
}

fn account_kernels_command_type(request: &crate::local::AccountKernelsRequest) -> &'static str {
    match request {
        crate::local::AccountKernelsRequest::List {} => "account_kernels.list",
        crate::local::AccountKernelsRequest::Unlink { .. } => "account_kernels.unlink",
        crate::local::AccountKernelsRequest::UndoUnlink { .. } => "account_kernels.undo_unlink",
    }
}
