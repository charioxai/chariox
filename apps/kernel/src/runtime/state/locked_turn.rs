//! Row 1409: the owner spoke to an agent on the locked phone. What the agent does in that turn
//! runs, except what reaches other people, spends, deletes for good, touches security or reads
//! private messages: that waits for the unlock. [`waits_while_locked`] is the only place that
//! decides it. It judges the action, never an App's name.
use super::kernel_access::{is_agent_messages_write, restricted_request};
use crate::local::{
    CallCommand, CameraCommand, ContactsCommand, DeviceCommand, DeviceRequest, LocalDaemonRequest,
    LocationCommand, MobileCommand, StoreRequest, VoiceCommand, VoiceRequest, WatcherRequest,
};
use chariox_app_package::v2::{StandingClass, UiActionEffect};

/// What the machine knows about an action before it runs.
pub(crate) enum Action<'a> {
    App(AppAction<'a>),
    /// One of Chariox's own tools, by the name the agent called.
    Tool(&'a str),
    /// What a general tool or the command line asks of the machine.
    Request(&'a LocalDaemonRequest),
    /// A connector, an MCP server or a script: nothing it says about itself is signed.
    Extension,
}

/// What an App signed about one of its actions.
pub(crate) struct AppAction<'a> {
    /// `None`: the App declares nothing for it.
    pub(crate) effect: Option<UiActionEffect>,
    /// Every standing class any action of the App carries.
    pub(crate) app_classes: &'a [StandingClass],
    /// `network`, `tcp` or `connections` in its manifest.
    pub(crate) leaves_the_machine: bool,
    /// The input names an agent and the App may wake agents.
    pub(crate) wakes_an_agent: bool,
}

pub(crate) fn waits_while_locked(action: &Action<'_>) -> bool {
    match action {
        Action::App(action) => app_action_waits(action),
        Action::Tool(name) => own_tool(name) != OwnTool::Runs,
        Action::Request(request) => request_waits(request),
        Action::Extension => true,
    }
}

fn app_action_waits(action: &AppAction<'_>) -> bool {
    use UiActionEffect::{Approval, PersonConfirmed, Read, Write};
    let holds_messages = action.app_classes.contains(&StandingClass::SendMessage);
    match action.effect {
        _ if action.wakes_an_agent || holds_messages => true,
        Some(Approval | PersonConfirmed) => true,
        // An App with a class for shared places signs comments and replies as plain writes.
        Some(Write) => !action.app_classes.is_empty(),
        Some(Read) => false,
        None => action.leaves_the_machine,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum OwnTool {
    Runs,
    Waits,
    Unknown,
}

/// Chariox's own tools by their name without prefix, `.` as `_`. A family ends in `*`.
const RUNS: &[&str] = &[
    "agent_app_action",
    "agents_*",
    "app_view_catalog",
    "app_view_changes",
    "app_view_state",
    "app_views",
    "appearance_*",
    "apply_patch",
    "patch_artifact",
    "call_status",
    "commands_*",
    "device_camera",
    "edit_artifact",
    "environment_check",
    "environment_propose",
    "environment_read",
    "environment_save",
    "environment_setup",
    "environment_update",
    "events_*",
    "file_copy",
    "files_*",
    "get_session_agent",
    "guides_*",
    "handoff_request",
    "history_*",
    "http_request",
    "images_load",
    "jobs_*",
    "kernel_browser",
    "kernel_browser_share",
    "kernel_computer",
    "list_credential_handles",
    "list_extensions",
    "list_session_agents",
    "list_skills",
    "load_*",
    "machines_limits",
    "machines_options",
    "machines_status",
    "manage_skills",
    "mandate_list_resources",
    "mandate_record_resource",
    "meta_*",
    "move_artifact",
    "notification_sources",
    "notification_unsubscribe",
    "notify_person",
    "owner_view",
    "peek_agent",
    "permission_prompt",
    "promote_agent_message",
    "query_recall",
    "read_*",
    "request_popup",
    "room_*",
    "search_recall",
    "send_agent_message",
    "slice_*",
    "store_get",
    "store_list",
    "terminal_*",
    "tools_find",
    "trace_*",
    "ui_catalog",
    "ui_changes",
    "ui_clients",
    "ui_highlight",
    "ui_point",
    "ui_state",
    "vault_uses",
    "visual_*",
    "watcher_dry_run",
    "watcher_status",
    "whats_new",
    "workflow_code_canvas_contract",
    "workflow_code_export",
    "workflow_code_list",
    "workflow_code_package_export",
    "workflow_code_read",
    "workflow_code_run",
    "workflow_code_source_export*",
    "workflow_code_validate",
    "workflow_registry_get",
    "workflow_registry_list",
    "workflow_registry_run",
    "write_artifact",
    // Judged by the request they carry, or by what the App signed.
    "app_view_batch",
    "app_view_invoke",
    "device_wifi",
    "kernel_request",
];
const WAITS: &[&str] = &[
    // Other people, private messages.
    "call_*",
    "messages_*",
    // The Vault, access and accounts.
    "agent_auth_register",
    "environment_use_vault_entry",
    "http_request_with_credential",
    "kernel_browser_paste_secret",
    "kernels_*",
    "manage_credential_vault",
    "oauth_*",
    "paste_secret_*",
    "privileged_run",
    "register_*",
    "request_credential_secret",
    "request_extension",
    "send_secret_to_terminal",
    "store_install",
    "vault_*",
    // Spends, or ends something that costs money.
    "machines_acquire",
    "machines_release",
    "machines_set_limits",
    // Gone for good.
    "delete_artifact",
    "mandate_revoke_resource",
    "mandate_set_resource_revoke",
    // Sets up work that later runs without the owner.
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
    // Presses anything a person could press on another screen.
    "ui_batch",
    "ui_invoke",
];

fn own_tool(name: &str) -> OwnTool {
    let name = name.strip_prefix("mcp__chariox__").unwrap_or(name);
    let name = name.replace('.', "_");
    let name = name.strip_prefix("chariox_").unwrap_or(&name);
    // The Meta names of the workflow tools do the same work.
    let name = match name.strip_prefix("meta_") {
        Some(rest) if rest.starts_with("workflow_") => rest,
        _ => name,
    };
    // The most exact entry decides: `call_status` before `call_*`.
    let best = |list: &[&str]| {
        list.iter()
            .filter(|entry| match entry.strip_suffix('*') {
                Some(family) => name.starts_with(family),
                None => **entry == name,
            })
            .map(|entry| entry.len())
            .max()
    };
    match (best(RUNS), best(WAITS)) {
        (None, None) => OwnTool::Unknown,
        (runs, waits) if runs > waits => OwnTool::Runs,
        _ => OwnTool::Waits,
    }
}

fn request_waits(request: &LocalDaemonRequest) -> bool {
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
    use UiActionEffect::{Approval, PersonConfirmed, Read, Write};

    fn app(effect: Option<UiActionEffect>, app_classes: &[StandingClass], out: bool) -> bool {
        waits_while_locked(&Action::App(AppAction {
            effect,
            app_classes,
            leaves_the_machine: out,
            wakes_an_agent: false,
        }))
    }

    /// Each App as it signs its actions today; the rule never sees its name.
    #[test]
    fn row_1409_apps_work_on_the_locked_phone_except_what_reaches_other_people() {
        let mail = [StandingClass::SendMessage];
        let github = [
            StandingClass::Merge,
            StandingClass::Close,
            StandingClass::Review,
        ];
        for (what, waits, expected) in [
            ("calendar: read", app(Some(Read), &[], true), false),
            ("calendar: add an entry", app(Some(Write), &[], true), false),
            (
                "calendar: invite",
                app(Some(PersonConfirmed), &[], true),
                true,
            ),
            (
                "todo: declares nothing, no way out",
                app(None, &[], false),
                false,
            ),
            ("documents: change", app(Some(Write), &[], false), false),
            ("documents: delete", app(Some(Approval), &[], false), true),
            ("mail: read", app(Some(Read), &mail, true), true),
            ("mail: send", app(Some(PersonConfirmed), &mail, true), true),
            ("github: read", app(Some(Read), &github, true), false),
            ("github: comment", app(Some(Write), &github, true), true),
            (
                "slack: declares nothing, has a connection",
                app(None, &[], true),
                true,
            ),
        ] {
            assert_eq!(waits, expected, "{what}");
        }
        let todo_for_an_agent = AppAction {
            effect: None,
            app_classes: &[],
            leaves_the_machine: false,
            wakes_an_agent: true,
        };
        assert!(waits_while_locked(&Action::App(todo_for_an_agent)));
        assert!(waits_while_locked(&Action::Extension));
    }

    #[test]
    fn row_1409_own_tools_that_send_pay_delete_or_open_the_vault_wait() {
        for name in [
            "chariox.call.place",
            "mcp__chariox__chariox_messages_send",
            "chariox_messages_read_thread",
            "chariox.vault.use_env",
            "chariox.machines.acquire",
            "chariox.meta.workflow_code.apply",
            "chariox.delete_artifact",
            "chariox.ui_invoke",
        ] {
            assert!(waits_while_locked(&Action::Tool(name)), "{name}");
        }
        for name in [
            "chariox.call.status",
            "chariox.kernel_browser",
            "chariox.terminal_send",
            "chariox.jobs.run",
            "chariox.files.trash",
            "chariox.history.read",
            "chariox.meta.workflow_code.list",
        ] {
            assert!(!waits_while_locked(&Action::Tool(name)), "{name}");
        }
        assert!(waits_while_locked(&Action::Tool("chariox.something_new")));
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
