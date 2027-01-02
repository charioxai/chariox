// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1409: the owner spoke to an agent on the locked phone. Which of the agent's steps wait for
//! the unlock. What an action does comes from [`action_facts`]; here is only what is not a fact
//! about one action: work set up for later, another screen, and the same acts asked for as a
//! request (a general tool, a room command, the `chariox` command line).
use super::kernel_access::{is_agent_messages_write, restricted_request};
use crate::error::DaemonError;
use crate::local::{
    CallCommand, CameraCommand, DeviceCommand, DeviceRequest, LocalDaemonRequest, LocationCommand,
    MobileCommand, PersonContactsCommand, StoreRequest, VoiceCommand, VoiceRequest, WatcherRequest,
};
use crate::runtime::action_facts::{
    names_tool, own_tool_facts, plain_tool_name, waits_while_locked,
};

/// An agent's program gives up on a call that waits much longer.
const HOLD: std::time::Duration = std::time::Duration::from_secs(8 * 60);

fn still_locked() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "locked_phone",
        message: "The PIN was not entered in time; nothing was done. Tell the person in one short sentence."
            .into(),
    }
}

fn pin_cancelled() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "locked_phone_pin_cancelled",
        message: "The PIN pad was closed without entering the PIN; nothing was done. Tell the person in one short sentence."
            .into(),
    }
}

impl super::KernelRuntimeState {
    /// A remote phone's authority is independent of this machine's lock.
    fn locked_turn(&self, session_id: &str, agent_id: &str) -> Option<String> {
        let id = self.active_spoken_prompt(session_id, agent_id)?;
        (!matches!(self.phone_guard(&id), Ok(None))
            || (self.device_services().is_locked()
                && self.device_services().spoken_turns().has(&id)))
        .then_some(id)
    }

    pub fn turn_waits_for_unlock(&self, session_id: &str, agent_id: &str) -> bool {
        self.locked_turn(session_id, agent_id).is_some()
    }

    /// Returns at once in every other turn. In a spoken one it waits for the unlock and then lets
    /// the same call go on; it ends with an error when the turn ends or the wait gets too long.
    pub async fn hold_until_unlocked(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let Some(turn) = self.active_spoken_prompt(session_id, agent_id) else {
            return Ok(());
        };
        self.hold_spoken_action(session_id, agent_id, &turn)
            .await
            .map(|_| ())
    }

    pub(super) fn check_spoken_action(
        &self,
        turn: &str,
        origin: Option<&str>,
    ) -> Result<(), DaemonError> {
        if self.phone_guard(turn)?.as_deref() != origin
            || origin.is_some_and(|root| !self.live_phone_origin(root))
            || (self.device_services().is_locked()
                && self.device_services().spoken_turns().has(turn))
        {
            return Err(still_locked());
        }
        Ok(())
    }

    pub(super) async fn hold_spoken_action(
        &self,
        session_id: &str,
        agent_id: &str,
        turn: &str,
    ) -> Result<Option<String>, DaemonError> {
        let origin = self.phone_guard(turn)?;
        if self.device_services().is_locked() && self.device_services().spoken_turns().has(turn) {
            self.wait_on_local_lock(session_id, agent_id, turn).await?;
        }
        if let Some(root) = &origin {
            tokio::time::timeout(HOLD, self.ask_phone(root, session_id, agent_id, turn))
                .await
                .map_err(|_| still_locked())??;
        }
        if self.active_spoken_prompt(session_id, agent_id).as_deref() != Some(turn) {
            return Err(still_locked());
        }
        self.check_spoken_action(turn, origin.as_deref())?;
        Ok(origin)
    }

    async fn wait_on_local_lock(
        &self,
        session_id: &str,
        agent_id: &str,
        turn: &str,
    ) -> Result<(), DaemonError> {
        let device = self.device_services();
        let shown = device.talk();
        let waits = crate::local::LockTalkState::WaitsForUnlock;
        device.show_talk(Some(crate::local::LockTalk {
            state: waits,
            ..shown
                .clone()
                .unwrap_or_else(|| crate::local::LockTalk::new(waits))
        }));
        let mut locked = device.subscribe_lock_changes();
        let mut cancelled = device.subscribe_pin_wait_cancelled();
        let _ = *cancelled.borrow_and_update();
        let turn_ended = async {
            while self.locked_turn(session_id, agent_id).as_deref() == Some(turn) {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
            // An unlock ends this loop too; the select below sees it first.
        };
        let speak = async {
            #[cfg(all(target_os = "linux", not(chariox_device_unsupported)))]
            self.speak_pin_prompt_aloud(session_id, agent_id).await;
            std::future::pending::<()>().await;
        };
        enum WaitOutcome {
            Unlocked,
            Cancelled,
            TimedOut,
        }
        let outcome = tokio::select! {
            biased;
            changed = locked.wait_for(|locked| !locked) => {
                if changed.is_ok() { WaitOutcome::Unlocked } else { WaitOutcome::TimedOut }
            }
            changed = cancelled.changed() => {
                if changed.is_ok() { WaitOutcome::Cancelled } else { WaitOutcome::TimedOut }
            }
            () = turn_ended => {
                if !device.is_locked() { WaitOutcome::Unlocked } else { WaitOutcome::TimedOut }
            }
            () = tokio::time::sleep(HOLD) => WaitOutcome::TimedOut,
            () = speak => unreachable!(),
        };
        match outcome {
            WaitOutcome::Unlocked => {
                device.show_talk(None);
                Ok(())
            }
            WaitOutcome::Cancelled => {
                device.show_talk(shown);
                Err(pin_cancelled())
            }
            WaitOutcome::TimedOut => {
                device.show_talk(shown);
                Err(still_locked())
            }
        }
    }

    /// The door for every tool but an App's own.
    pub async fn hold_tool_until_unlocked(
        &self,
        auth_token: &str,
        tool: &str,
    ) -> Result<(), DaemonError> {
        if !tool_waits(tool) {
            return Ok(());
        }
        let mut surface_rx = self.ui_surfaces.subscribe_registered();
        let mut waited = false;
        for run in self
            .owned
            .provider_store
            .get_runs_by_runtime_mcp_auth_token(auth_token)
        {
            if let Some(agent) = run.agent_instance_id() {
                if self.locked_turn(run.session_id(), agent).is_some() {
                    self.hold_until_unlocked(run.session_id(), agent).await?;
                    waited = true;
                }
            }
        }
        // Row 2493: right after a spoken locked-phone turn unlocks, give the phone's web client
        // a brief window to re-register its Phone UI surface before running ui_invoke / ui_batch
        // (ignoring any concurrently open remote Desktop surface).
        if waited && names_tool(PRESSES, &plain_tool_name(tool)).is_some() {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
            while !self
                .ui_surfaces
                .has_live_surface_of_kind(crate::local::UiSurfaceKind::Phone)
            {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                if tokio::time::timeout(remaining, surface_rx.changed())
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
        Ok(())
    }

    /// The door for what a general tool or a room command asks of the machine.
    pub async fn hold_request_until_unlocked(
        &self,
        session_id: &str,
        agent_id: &str,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        if !request_waits(request) {
            return Ok(());
        }
        self.hold_until_unlocked(session_id, agent_id).await
    }

    /// The same door where nothing can wait (the `chariox` command line): it refuses.
    pub fn refuse_request_while_locked(
        &self,
        agent_id: &str,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        if !request_waits(request) {
            return Ok(());
        }
        let session = self
            .owned
            .agent_store
            .get_agent(agent_id)?
            .session_id()
            .to_owned();
        match self.locked_turn(&session, agent_id) {
            Some(_) => Err(still_locked()),
            None => Ok(()),
        }
    }

    pub async fn hold_app_action_until_unlocked(
        &self,
        session: &str,
        agent: &str,
        name: &str,
        input: &serde_json::Value,
        waits: bool,
    ) -> Result<(), DaemonError> {
        if waits
            || crate::runtime::app_approved_operations::schedules_for_others(name)
            || self.input_names_an_agent(input)
        {
            self.hold_until_unlocked(session, agent).await?;
        }
        Ok(())
    }

    /// An input that names an agent or an Assistant, at any depth.
    pub fn input_names_an_agent(&self, input: &serde_json::Value) -> bool {
        match input {
            serde_json::Value::String(text) => {
                self.owned.agent_store.get_agent(text).is_ok() || self.assistant_room(text).is_ok()
            }
            serde_json::Value::Array(items) => {
                items.iter().any(|item| self.input_names_an_agent(item))
            }
            serde_json::Value::Object(fields) => fields
                .values()
                .any(|field| self.input_names_an_agent(field)),
            _ => false,
        }
    }
}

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
pub fn tool_waits(tool: &str) -> bool {
    let own = ["chariox.", "chariox_", "mcp__chariox__"];
    if !own.iter().any(|prefix| tool.starts_with(prefix)) {
        return false;
    }
    let name = plain_tool_name(tool);
    names_tool(SETS_UP_WORK, &name).is_some()
        || names_tool(PRESSES, &name).is_some()
        || own_tool_facts(tool).is_none_or(|facts| waits_while_locked(&facts))
}

pub fn request_waits(request: &LocalDaemonRequest) -> bool {
    use LocalDaemonRequest as R;
    if restricted_request(request) || is_agent_messages_write(request) {
        return true;
    }
    match request {
        R::Call(call) => !matches!(
            call.command,
            CallCommand::Status | CallCommand::Decline { .. } | CallCommand::Hangup { .. }
        ),
        R::Messages(_) => true,
        R::Device(DeviceRequest { command }) => device_waits(command),
        R::PersonContacts(contacts) => contacts_wait(&contacts.command),
        R::Voice(VoiceRequest { command }) => matches!(
            command,
            VoiceCommand::SetService { .. }
                | VoiceCommand::ClearService
                | VoiceCommand::BindAppProvider { .. }
        ),
        // Answers a question that was put to the person.
        R::RespondToInteraction(_) | R::RespondToHandoff(_) | R::AcceptAppHostAction(_) => true,
        // Gives other agents work past the tools that hand the mark on.
        R::SubmitPrompt(_) | R::SubmitPrompts(_) | R::SpawnAgent(_) | R::SpawnAgents(_) => true,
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
        R::ExportDebugBundle(_)
        | R::ApproveBrowserImport(_)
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
        | R::AccountJoin(_)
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
        | R::SetAppAgentRule(_)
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

/// What takes contacts away or hands them all out, and the answers to questions put to the person.
fn contacts_wait(command: &PersonContactsCommand) -> bool {
    matches!(
        command,
        PersonContactsCommand::Delete { .. }
            | PersonContactsCommand::ExportVcard { .. }
            | PersonContactsCommand::UndoImport { .. }
            | PersonContactsCommand::PutBookBack
            | PersonContactsCommand::AnswerMaybeOne { .. }
            | PersonContactsCommand::AnswerBookGone { .. }
    )
}

fn device_waits(command: &DeviceCommand) -> bool {
    match command {
        DeviceCommand::Lock(_) => true,
        DeviceCommand::Mobile(command) => !matches!(command, MobileCommand::Status),
        DeviceCommand::Camera(command) => matches!(command, CameraCommand::DeleteMedia { .. }),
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
        let contacts =
            |command| LocalDaemonRequest::PersonContacts(PersonContactsRequest { command });
        let id = || "contact-1".to_string();
        assert!(request_waits(&contacts(PersonContactsCommand::Delete {
            id: id()
        })));
        assert!(!request_waits(&contacts(PersonContactsCommand::Get {
            id: id()
        })));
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
            PreviewWorkflowSchedule ListCloudRelayLoginApprovals ReadAgentVisitorAccess \
            OpenAgentTriggerVisitor ReadAgentTriggerPicture";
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
        let requests = include_str!("../../../../base/src/local/api/types/request.rs");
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
