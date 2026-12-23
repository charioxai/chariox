//! Row 1409: the owner spoke to an agent on the locked phone. Which of the agent's steps wait for
//! the unlock. What an action does comes from [`action_facts`]; here is only what is not a fact
//! about one action: work set up for later, another screen, and the same acts asked for as a
//! request (a general tool, a room command, the `chariox` command line).
use super::kernel_access::{is_agent_messages_write, restricted_request};
use crate::local::{
    CallCommand, CameraCommand, ContactsCommand, DeviceCommand, DeviceRequest, LocalDaemonRequest,
    LocationCommand, MobileCommand, StoreRequest, VoiceCommand, VoiceRequest, WatcherRequest,
};
use crate::runtime::action_facts::{
    names_tool, own_tool_facts, plain_tool_name, waits_while_locked,
};

/// Sets up work that later runs without the owner. A timer or a reminder is not among them: it
/// wakes the same agent, and its turn keeps the mark.
const SETS_UP_WORK: &[&str] = &[
    "notification_subscribe",
    "watcher_activate",
    "watcher_create",
    "watcher_remove",
    "workflow_code_apply",
    "workflow_code_create",
    "workflow_code_delete",
    "workflow_code_import",
    "workflow_code_package_import",
    "workflow_code_update",
    "workflow_registry_add*",
    "workflow_registry_delete",
    "workflow_registry_load",
];
/// Presses anything a person could press on another screen.
const PRESSES: &[&str] = &["ui_batch", "ui_invoke"];

/// Whether a tool waits, an App's own actions aside. One of Chariox's own tools that nobody
/// described waits too. The tools of connectors, other servers and own scripts run, as a browser
/// and commands do: the agent is told not to send, call, pay or delete for good through them.
pub(crate) fn tool_waits(tool: &str) -> bool {
    let own = ["chariox.", "chariox_", "mcp__chariox__"];
    if !own.iter().any(|prefix| tool.starts_with(prefix)) {
        return false;
    }
    let name = plain_tool_name(tool);
    names_tool(SETS_UP_WORK, &name).is_some()
        || names_tool(PRESSES, &name).is_some()
        || own_tool_facts(tool).is_none_or(|facts| waits_while_locked(&facts))
}

pub(crate) fn request_waits(request: &LocalDaemonRequest) -> bool {
    use LocalDaemonRequest as R;
    if restricted_request(request) || is_agent_messages_write(request) {
        return true;
    }
    match request {
        R::Call(call) => !matches!(
            call.command,
            CallCommand::Status { .. } | CallCommand::Decline { .. } | CallCommand::Hangup { .. }
        ),
        R::Messages(_) => true,
        R::Device(DeviceRequest { command }) => device_waits(command),
        R::Voice(VoiceRequest { command }) => matches!(
            command,
            VoiceCommand::SetService { .. }
                | VoiceCommand::ClearService { .. }
                | VoiceCommand::BindAppProvider { .. }
        ),
        // Answers a question that was put to the person.
        R::RespondToInteraction(_) | R::RespondToHandoff(_) | R::AcceptAppHostAction(_) => true,
        // An App's own window: its buttons are the person's.
        R::CallUserAppView(_) => true,
        R::Watcher(watcher) => matches!(
            watcher,
            WatcherRequest::Create { .. }
                | WatcherRequest::Update { .. }
                | WatcherRequest::Activate { .. }
                | WatcherRequest::Remove { .. }
        ),
        R::Store(store) => matches!(store, StoreRequest::Install { .. }),
        // Accounts, access, deleting for good, and work that later runs without the owner.
        R::ApproveBrowserImport(_)
        | R::RegisterCredential(_)
        | R::UpsertCredential(_)
        | R::RemoveCredential(_)
        | R::ListProviderAccountCopyOffers(_)
        | R::CopyProviderAccountToKernel(_)
        | R::CopyProviderAccountFromKernel(_)
        | R::CopyVaultEntryToKernel(_)
        | R::SetProviderAccountCredential(_)
        | R::CreateProviderAccountProfile(_)
        | R::LinkProviderAccountProfile(_)
        | R::ImportNativeProviderAccountProfile(_)
        | R::RemoveProviderAccountProfile(_)
        | R::DeleteProviderAccountProfileData(_)
        | R::ImportSliceProviderAuth(_)
        | R::RemoveSliceProviderAuth(_)
        | R::StartSliceProviderLogin(_)
        | R::StartProviderLogin(_)
        | R::SendProviderLoginInput(_)
        | R::SendProviderLoginVaultEntry(_)
        | R::LogoutProvider(_)
        | R::SetCredentialSecret(_)
        | R::DeleteCredentialSecret(_)
        | R::RequestVaultSecret(_)
        | R::RequestKernelSudo(_)
        | R::ExtendKernelSudo(_)
        | R::RevokeKernelAccessGrant(_)
        | R::ForgetGatewayKernel(_)
        | R::ApproveRemoteMachine(_)
        | R::ForgetRemoteMachine(_)
        | R::RevokePairedClient(_)
        | R::CloudAccountKernels(_)
        | R::IssueOwnMachineEnrollment(_)
        | R::CreateSessionInvite(_)
        | R::RevokeSessionInvite(_)
        | R::ArmDeploymentCredentialEnrollment(_)
        | R::RequestCredentialEnrollmentInteraction(_)
        | R::GrantAppConnection(_)
        | R::RevokeAppConnection(_)
        | R::GrantAppAccount(_)
        | R::RevokeAppAccount(_)
        | R::StartAppOAuth(_)
        | R::GrantAppStanding(_)
        | R::RevokeAppStanding(_)
        | R::RevokeAppAgentPermission(_)
        | R::GrantAppFile(_)
        | R::RevokeAppFileGrants(_)
        | R::GrantAppFolder(_)
        | R::RevokeAppFolderGrant(_)
        | R::BeginAppInstall(_)
        | R::BeginAppUpdate(_)
        | R::BeginAppDevPush(_)
        | R::BeginAppPublisherEnrollment(_)
        | R::UninstallApp(_)
        | R::RestoreAppDataSnapshot(_)
        | R::GrantAgentExtension(_)
        | R::RevokeAgentExtension(_)
        | R::InstallMcpServer(_)
        | R::UpdateMcpServer(_)
        | R::UninstallMcpServer(_)
        | R::RegisterConnector(_)
        | R::UpsertConnector(_)
        | R::RegisterConnectorAdapter(_)
        | R::RegisterScript(_)
        | R::RemoveConnector(_)
        | R::RemoveConnectorAdapter(_)
        | R::RemoveScript(_)
        | R::RemoveEnvironment(_)
        | R::SetRemoteJobPolicy(_)
        | R::UpdateAgentConfig(_)
        | R::SetDefaultProviderAccountProfile(_)
        | R::RenameProviderAccountProfile(_)
        | R::ControlWorkflowPublicationRuntime(_)
        | R::ResendTriggerDelivery(_)
        | R::MachineAcquisition(_)
        | R::RestartKernel(_)
        | R::ApplyComponentUpdate(_)
        | R::DeleteProject(_)
        | R::DeleteSession(_)
        | R::DeleteKernel(_)
        | R::DeleteFinishedAgents(_)
        | R::DestroyAgent(_)
        | R::DeleteSlice(_)
        | R::ResetSliceState(_)
        | R::RestoreSliceBackup(_)
        | R::DeleteWorkspaceWorktree(_)
        | R::CreateAgentTrigger(_)
        | R::UpdateAgentTrigger(_)
        | R::DeleteAgentTrigger(_)
        | R::ConfigureAppAutomation(_)
        | R::CreateAppInboxRoute(_)
        | R::RemoveAppInboxRoute(_)
        | R::RegisterWorkflowNotificationSource(_)
        | R::AttachWorkflowNotification(_)
        | R::DetachWorkflowNotification(_)
        | R::RemoveNotificationSubscription(_)
        | R::UpdateNotificationSubscription(_)
        | R::StartEventGeneratorAuthorization(_)
        | R::InstallEventConnection(_)
        | R::ReconnectEventConnection(_)
        | R::RemoveEventConnection(_)
        | R::CreateWorkflow(_)
        | R::CreateAgentWorkflow(_)
        | R::ApplyWorkflowCode(_)
        | R::ApplyWorkflowCodeArtifact(_)
        | R::AddWorkflowRegistryEntry(_)
        | R::AddWorkflowRegistryEntryFromWorkflow(_)
        | R::DeleteWorkflowRegistryEntry(_)
        | R::LoadWorkflowRegistryEntry(_)
        | R::CreateWorkflowCodeArtifact(_)
        | R::UpdateWorkflowCodeArtifact(_)
        | R::BindWorkflowCodeSource(_)
        | R::UpdateWorkflowCodeSourceFromWorkflow(_)
        | R::DeleteWorkflowCodeArtifact(_)
        | R::ImportWorkflowCodeArtifact(_)
        | R::ImportWorkflowCodePackage(_)
        | R::ApplyWorkflowDesignOp(_)
        | R::CreateWorkflowPublication(_)
        | R::DisableWorkflowPublication(_)
        | R::BindWorkflowPublicationDeployment(_)
        | R::RegisterWorkflowPublicationEndpoint(_)
        | R::MaterializeWorkflowPublication(_)
        | R::ActivateWorkflowPublicationRuntime(_)
        | R::CreateWorkflowEndpoint(_)
        | R::BindWorkflowEndpoint(_)
        | R::AddWorkflowNode(_)
        | R::RemoveWorkflowNode(_)
        | R::UpdateWorkflowNodeInstructions(_)
        | R::AddWorkflowEdge(_)
        | R::RemoveWorkflowEdge(_)
        | R::CreateWorkflowWatchdog(_)
        | R::SetWorkflowWatchdogEnabled(_)
        | R::RemoveWorkflowWatchdog(_)
        | R::CreateWorkflowSchedule(_)
        | R::SetWorkflowScheduleEnabled(_)
        | R::RemoveWorkflowSchedule(_)
        | R::CreateWorkflowPromptQueue(_)
        | R::UpdateWorkflowPromptQueue(_)
        | R::RemoveWorkflowPromptQueue(_)
        | R::ClearWorkflowPromptQueue(_)
        | R::RemoveQueuedWorkflowPrompt(_)
        | R::UpdateQueuedWorkflowPrompt(_) => true,
        _ => false,
    }
}

fn device_waits(command: &DeviceCommand) -> bool {
    match command {
        DeviceCommand::Lock(_) => true,
        DeviceCommand::Mobile(command) => !matches!(command, MobileCommand::Status),
        DeviceCommand::Contacts(command) => {
            matches!(
                command,
                ContactsCommand::Delete { .. } | ContactsCommand::ExportVcard { .. }
            )
        }
        DeviceCommand::Camera(command) => matches!(
            command,
            CameraCommand::DeleteMedia { .. } | CameraCommand::SetPolicy { .. }
        ),
        DeviceCommand::Location(command) => matches!(
            command,
            LocationCommand::SetAgents { .. } | LocationCommand::SetEnabled { .. }
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::*;

    #[test]
    fn row_1409_a_timer_runs_and_a_workflow_or_watcher_waits() {
        for tool in [
            "chariox.watcher.create",
            "chariox.meta.workflow_code.apply",
            "chariox.workflow_registry.add",
            "chariox.ui_invoke",
            "chariox.call.place",
            "chariox.something_new",
        ] {
            assert!(tool_waits(tool), "{tool}");
        }
        for tool in [
            "weather_today",
            "mcp__github__list_issues",
            "chariox.events.timer",
            "chariox.workflow_code.run",
            "chariox.ui_state",
        ] {
            assert!(!tool_waits(tool), "{tool}");
        }
    }

    /// The way around the tools: the same act asked for as a command or on the command line.
    #[test]
    fn row_1409_the_same_acts_wait_as_commands() {
        let device = |command| LocalDaemonRequest::Device(DeviceRequest { command });
        let call = |command| LocalDaemonRequest::Call(CallRequest { command });
        assert!(request_waits(&device(DeviceCommand::Lock(
            LockCommand::Status
        ))));
        assert!(!request_waits(&device(DeviceCommand::Mobile(
            MobileCommand::Status
        ))));
        assert!(!request_waits(&call(CallCommand::Status)));
        let store = StoreRequest::List {
            query: None,
            category: None,
        };
        assert!(!request_waits(&LocalDaemonRequest::Store(store)));
    }

    /// A new request whose name sounds like one that waits has to be put on one side here.
    #[test]
    fn row_1409_every_request_that_sounds_risky_was_looked_at() {
        const RUN: &str = "GetVaultSecretStatus RenewKernelSudoRequester ListKernelAccessGrants \
            RemoveFolderSync GetAppPublisherEnrollment CancelAppPublisherEnrollment \
            GetAppInstallOperation CancelAppInstallOperation ListAppInstallations GetAppInstallation \
            GetAppInstallationJournal ListAppAccounts GetAppOAuthStatus CancelAppOAuth \
            ListAppFolderGrants GetRoomEnvironmentTabAccessibility ListProviderAccountProfiles \
            GetProviderAccountProfile RefreshProviderAccountProfile ListCredentials \
            GetCredentialVaultStatus LockCredentialVault PreflightProviderAccountPortability \
            ListPairedClients GetProviderLoginStatus CancelProviderLogin ResetPromptSetting \
            ResetAllPromptSettings InvokeAgentTrigger ReadAgentTriggerTranscript ReadAgentTriggerReply \
            ReadAgentTriggerHttpOptions ListWorkflowPublications GetWorkflowPublication \
            ExportWorkflowPublicationPackage ListWorkflowWatchdogs ListWorkflowSchedules \
            PreviewWorkflowSchedule";
        const RISKY: &[&str] = &[
            "Delete",
            "Remove",
            "Destroy",
            "Vault",
            "Credential",
            "Secret",
            "Login",
            "Account",
            "Grant",
            "Revoke",
            "Approve",
            "Pair",
            "Invite",
            "Publi",
            "Install",
            "OAuth",
            "Forget",
            "Reset",
            "Sudo",
            "Access",
            "Watchdog",
            "Schedule",
            "Trigger",
        ];
        let requests = include_str!("../../local/api/types/request.rs");
        let requests = requests
            .split("pub enum LocalDaemonRequest ")
            .nth(1)
            .unwrap();
        let requests = requests.split("\n}\n").next().unwrap();
        let rules = concat!(
            include_str!("locked_turn.rs"),
            include_str!("kernel_access/policy.rs")
        );
        let mut seen = 0;
        for line in requests.lines() {
            let Some(name) = line.strip_prefix("    ") else {
                continue;
            };
            if !name.starts_with(|first: char| first.is_ascii_uppercase()) {
                continue;
            }
            let end = name
                .find(|c: char| !c.is_ascii_alphanumeric())
                .unwrap_or(name.len());
            let name = &name[..end];
            seen += 1;
            let sorted = ["R::", "LocalDaemonRequest::"].iter().any(|path| {
                rules
                    .split(&format!("{path}{name}"))
                    .skip(1)
                    .any(|rest| !rest.starts_with(|c: char| c.is_ascii_alphanumeric()))
            });
            assert!(
                sorted
                    || !RISKY.iter().any(|word| name.contains(word))
                    || RUN.split_whitespace().any(|run| run == name),
                "{name}: does it wait on the locked phone?"
            );
        }
        assert!(seen > 500, "{seen}");
    }
}
