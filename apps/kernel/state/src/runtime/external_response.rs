// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08 / MP-10 / MP-11: one response boundary for local grants and sudo MCP.
//! Secret-bearing replies are classified by response type, never request name.
//! The exhaustive match forces review when a response variant is added.
use crate::error::DaemonError;
use crate::local::LocalDaemonResponse;
use crate::runtime::command::KernelCommand;
use crate::runtime::kernel_access::Refusal;

pub fn finish_response(
    command: &KernelCommand,
    result: Result<LocalDaemonResponse, DaemonError>,
) -> Result<LocalDaemonResponse, DaemonError> {
    if command.external_grant_id().is_some() {
        // Provider and parser diagnostics can echo stored values: the shared mapper's code and
        // retryability stay, and the message passes through the secret scrubber.
        let response = result.map_err(protect_error)?;
        return project(response);
    }
    if command.reach_caller_id().is_some() {
        return result.and_then(redact_credential_response);
    }
    result
}

pub fn redact_credential_response(
    response: LocalDaemonResponse,
) -> Result<LocalDaemonResponse, DaemonError> {
    if !matches!(response_policy(&response), ResponsePolicy::Credential) {
        return Ok(response);
    }
    project(response)
}

pub fn redact_on_behalf_of_credential_response(value: &mut serde_json::Value) {
    let Some(name) = value
        .as_object()
        .filter(|fields| fields.len() == 1)
        .and_then(|fields| fields.keys().next())
        .map(String::as_str)
    else {
        return;
    };
    if matches!(
        serialized_response_policy(name),
        Ok(ResponsePolicy::Credential)
    ) {
        redact_secret_values(value);
    }
}

pub fn protect_error(error: DaemonError) -> DaemonError {
    // A kernel file error says what to do next in words the kernel wrote from the
    // agent's own path; it carries no provider or parser text.
    if matches!(&error, DaemonError::MachineRequest { .. }) {
        return error;
    }
    // A terminal on a worker answers in the same words, arriving through the relay.
    if let DaemonError::RelayTransport { code, message, .. } = &error {
        if crate::room_terminal::is_public_code(code) {
            return DaemonError::MachineRequest {
                code: code.clone(),
                message: message.clone(),
            };
        }
    }
    // A terminal error ("this Room has no terminal `t`", "terminal `t` has ended; open a
    // new terminal") is the kernel's own sentence about an id the agent sent.
    if matches!(
        &error,
        DaemonError::LocalTransport {
            operation: "room terminal",
            ..
        }
    ) {
        return error;
    }
    // These exact lifecycle messages are kernel constants, never provider or
    // parser output. Preserve refusal/revocation so callers can react correctly.
    if matches!(&error, DaemonError::LocalTransport { operation: "kernel access", message }
        if public_error_message(message))
    {
        return error;
    }
    // The kernel's own sentence about a steer it already delivered: only its id rides along.
    if matches!(&error, DaemonError::SteerDeliveredEventUnrecorded { .. }) {
        return error;
    }
    // A session alias the agent chose, and the session that holds it: the kernel's own
    // sentence about names the agent sent, so the agent can pick another alias.
    if matches!(
        &error,
        DaemonError::SessionAliasConflict { .. } | DaemonError::InvalidSessionAlias { .. }
    ) {
        return error;
    }
    // Any other refusal keeps the kernel's own words so the caller and the owner can act
    // on the reason; only secret-shaped text is cut out. A code with a written remediation
    // says that instead, since its own text may name what the caller sent.
    let mapped = crate::transport::kernel_protocol::map_kernel_error(&error);
    let message = match crate::error::actionable_refusal_message(&mapped.code) {
        Some(remediation) => remediation.to_string(),
        None => crate::secret_redaction::redact_secrets(&mapped.message).into_owned(),
    };
    DaemonError::ExternalRequestFailed {
        code: mapped.code,
        message,
        retryable: mapped.retryable,
    }
}

pub fn public_error_message(message: &str) -> bool {
    // MP-11: accept only exact lifecycle constants, including the canonical
    // transport Display wrapper. Never accept a prefix with arbitrary suffixes.
    [
        "grant revoked or expired",
        "sudo request refused",
        "sudo request revoked",
        "sudo request cancelled",
        "sudo request expired; answer the popup in a Chariox terminal",
        "queued sudo was revoked",
        "sudo authorization revoked before dispatch",
    ]
    .into_iter()
    .chain(Refusal::ALL.map(Refusal::message))
    .any(|known| {
        message == known || message == crate::runtime::kernel_access::error(known).to_string()
    })
}

pub fn denied() -> DaemonError {
    crate::runtime::kernel_access::error(
        "external response withheld: operation failed or reply may contain credentials; use the host terminal",
    )
}

// MP-11: one inventory drives typed router/MCP and raw cached socket replies.
// Added response variants make this typed match non-exhaustive; unknown wire
// variants fail closed at the final connection boundary.
#[derive(Clone, Copy)]
pub enum ResponsePolicy {
    Public,
    Credential,
    Withhold,
}
macro_rules! response_policies {
    ($($policy:ident => [$($variant:ident),* $(,)?]),* $(,)?) => {
        fn response_policy(response: &LocalDaemonResponse) -> ResponsePolicy {
            match response { $($(LocalDaemonResponse::$variant { .. } => ResponsePolicy::$policy,)*)* }
        }
        fn serialized_response_policy(name: &str) -> Result<ResponsePolicy, DaemonError> {
            match name { $($(stringify!($variant) => Ok(ResponsePolicy::$policy),)*)* _ => Err(denied()) }
        }
    };
}
response_policies! {
    Credential => [
        CredentialRegistered,
        CredentialUpserted,
        CredentialRemoved,
        Credential,
        CredentialsListed,
    ],
    Withhold => [
        MachineRoomResources,
        NativeProviderServer,
        OwnerViewStatus,
        OwnerVault,
        CredentialVaultKeySealed,
        SessionViewAttached,
        SessionInviteCreated,
        // MP-11: user App views carry App frontends and channel data.
        ClientAppView,
        UserAppViewFrontend,
        AppConfirmationInputChunk,
        AppOAuthFlow,
        UserAppViewsChanged,
        AppViewPrepareReadyAck,
        AppViewOperation,
        DebugBundleExported,
        McpServerInstalled,
        McpServerUpdated,
        McpServersImported,
        ProviderCapabilitiesImported,
        McpServer,
        McpServersListed,
        ConnectorRegistered,
        ConnectorUpserted,
        ConnectorAdapterRegistered,
        ConnectorAdapterRemoved,
        ConnectorAdapter,
        ConnectorAdaptersListed,
        ConnectorRemoved,
        Connector,
        ConnectorsListed,
        CloudRelayStatus,
        CloudRelayLoginStarted,
        CloudRelayLoginPolled,
        CloudRelayConnected,
        CloudRelayClientTokenIssued,
        KernelClientConnectionResolved,
        SliceProviderLoginStarted,
        PairingInviteCreated,
        PairingInviteJoined,
        TerminalPairingLinkCreated,
        TerminalPairingLinkJoined,
        RelayIssuer,
        RelayClientTokenIssued,
        ProviderLoginStarted,
        ProviderLoginStatus,
        ProviderLoginCancelled,
        ProviderLogoutStarted,
        CredentialEnrollmentInteractionResolved,
        EventGeneratorAuthorizationStarted,
        EventConnectionAuthorizationStarted,
        EventConnectionAuthorizationObserved,
        // MP-08/MP-11: user-domain browser and capture replies stay on the host terminal;
        // Notes, Dictation, Voice, Call and owner App-view operations are authorized per-grant
        // at dispatch for accepted outside agents and pass through secret redaction below.
        KernelBrowser,
        VisibleRegionCaptured,
    ],
    Public => [
        // Row 2776: accepted outside agents are authorized at dispatch for the owner's Notes,
        // Dictation, Voice, Call and App-view operations; guest/unaccepted grants are refused
        // before dispatch and `project_response_body` still redacts secrets.
        UserAppViewOpened,
        UserAppViewsListed,
        UserAppViewClosed,
        UserAppViewCallResult,
        AppViewInspected,
        Notes,
        Dictation,
        Call,
        Voice,
        VoiceConversation,
        // The machine's Wi-Fi, Bluetooth, mobile, sound, screen and battery state: names, switches
        // and levels. The Wi-Fi password and SIM PIN travel only in the request and are in no reply.
        // The person's contacts are in the contacts replies: reading them is what an agent the
        // person let onto the machine asks for, and they are no credential.
        Device,
        // The Messages handler verifies the live owner before returning SMS data.
        // Keep normal credential redaction on the CLI response.
        Messages,
        Assistants,
        ControlPlane,
        MachineAcquisition,
        Store,
        EventSubscription,
        NotificationSources,
        EventsListed,
        EventsAcknowledged,
        EventsCursorExpired,
        // The single-use code is for the agent that asked; admission stays with the owner.
        OwnMachineEnrollment,
        WorkflowNotificationSourceRegistered,
        WorkflowNotificationAttached,
        WorkflowNotificationDetached,
        WorkflowNotifications,
        Watcher,
        Watchers,
        WatcherDryRun,
        WatcherRemoved,
        HandoffResolved,
        RoomWorkflowRunsControlled,
        ActivePromptSteered,
        GatewayWriteCompleted,
        CloudRelayLoginApproved,
        CloudRelayLoginApprovalsListed,
        CloudRelayLoggedOut,
        // MP-08 / MP-11: protection-filtered like ScreenshotCaptured and RoomBrowserArtifact.
        KernelSudoRequested,
        VaultSecretRequested,
        VaultSecretStatusReported,
        KernelSudoExtended,
        KernelAccessGranted,
        KernelAccessStatus,
        KernelAccessCovered,
        KernelAccessJobCovered,
        KernelAccessGrantsListed,
        OwnerInteractionsListed,
        UserDomainInteractionAnswered,
        KernelAccessRevoked,
        KernelSudoRequesterRenewed,
        GatewayKernelsListed,
        GatewayFanOut,
        AccountKernelsListed,
        AccountKernelUnlinked,
        AccountKernelRemovalUndone,
        GatewayCommandStatus,
        AttachmentsHeartbeated,
        GatewayKernelJoined,
        GatewayKernelForgotten,
        KernelFileStat,
        KernelDirectoryListed,
        KernelFileChunk,
        KernelFileWritten,
        KernelFilesTrashed,
        KernelTrashRestored,
        FileTransfer,
        FileTransfers,
        FolderSync,
        FolderSyncs,
        FolderSyncRemoved,
        RoomBrowserArtifact,
        RoomTerminal,
        AppPublisherEnrollmentStatus,
        AppInstallOperationStatus,
        AppDevPushBuilding,
        AppDevPushFailed,
        AppPackageUploadStatus,
        AppInstallationsListed,
        AppInstallation,
        AppInstallationJournal,
        AppDataSnapshotRestored,
        AppRequestFailed,
        AppWorker,
        AppAutomations,
        AppAutomation,
        AppViewPanelSet,
        AppLogs,
        AppInboxRoutes,
        AppConnections,
        AppAccounts,
        AppAgentRules,
        AppAgentPermissions,
        AppSet,
        DeploymentAppsPreview,
        DeploymentAppsConsent,
        AppFileGranted,
        AppExternalFilesOpened,
        AppFileExport,
        AppFileGrantsRevoked,
        AppFolderGrantsListed,
        AppFolderGranted,
        AppFolderRequestDeclined,
        AppFolderGrantRevoked,
        AppHostActionAccepted,
        AppInboxOccurrenceAccepted,
        SessionCreated,
        SessionAttached,
        SessionDetached,
        SessionMembersListed,
        SessionInviteJoined,
        SessionInviteRevoked,
        WorkspaceLinkCreated,
        WorkspaceLinksListed,
        WorkspaceLinkShown,
        WorkspaceLinkAttached,
        WorkspaceLinkDetached,
        WorkspaceLiveSyncStatus,
        WorkspaceLiveSyncModeUpdated,
        ProviderRunLaunched,
        NativeProviderInteractionResolved,
        ProviderRunLaunchAccepted,
        ProviderRunsLaunchAccepted,
        ProjectsListed,
        ProjectPinned,
        RoomPinned,
        ProjectCreated,
        ProjectRenamed,
        ProjectWorkspacesUpdated,
        ProjectArchived,
        ProjectDeleted,
        ProjectRestored,
        ArchivedSessionsListed,
        SessionRestored,
        // Value-free Environment: names, presence and Setup output with Secret values replaced.
        ProjectEnvironment,
        ProjectEnvironmentSaved,
        ProjectEnvironmentConflict,
        EnvironmentOperation,
        SessionsListed,
        SessionResolved,
        SessionState,
        FinishedRoomWork,
        AgentTaskUpdated,
        RoomEnvironmentState,
        BrowserImportConsent,
        RoomEnvironmentSlice,
        RoomEnvironmentResourceInventory,
        RoomEnvironmentTabAccessibility,
        RoomEnvironmentScreenshotCaptured,
        RoomEnvironmentScreenshotChunk,
        RoomEnvironmentEvents,
        RoomEnvironmentActionHistoryListed,
        RoomEnvironmentUpdated,
        RoomEnvironmentTakeoverUpdated,
        RoomEnvironmentInputReleased,
        RoomEnvironmentActionSubmitted,
        RoomEnvironmentClipboardRead,
        RoomEnvironmentActionCancellationUpdated,
        MetaagentTaskUpdated,
        MetaagentEventsListed,
        MetaagentCommandsSearched,
        MetaagentTurnOverview,
        MetaagentTurnBlob,
        MetaagentEventRead,
        MetaagentEventsAcked,
        TerminalCommandCatalog,
        DaemonHealth,
        KernelResourceTelemetry,
        ProviderRun,
        ProviderRunSelectionUpdated,
        ProviderCatalog,
        ClientCatalogRevisions,
        ClientCatalogSnapshot,
        KernelResourcesWatched,
        UiSurfaceRegistered,
        UiStateUpdated,
        UiActionAnswered,
        UiSurfaceUnregistered,
        ProviderCommandCatalogs,
        McpServerUninstalled,
        EnvironmentRegistered,
        EnvironmentRemoved,
        Environment,
        EnvironmentsListed,
        ScriptValidated,
        ScriptRegistered,
        ScriptRemoved,
        Script,
        ScriptsListed,
        ConnectorTested,
        SkillsV2,
        RelayStatus,
        RelayConfigured,
        MachineNameSet,
        UserConfig,
        UserConfigSchema,
        UserConfigUpdated,
        CredentialSecretStored,
        CredentialSecretDeleted,
        CredentialVaultStatus,
        CredentialVaultLocked,
        CredentialVaultUnlocked,
        CredentialVaultUnlockAtStartUpdated,
        CredentialVaultManaged,
        KernelRuntimeIdentityObserved,
        ManagedContextTransferStarted,
        ManagedContextTransferStatus,
        ManagedContextLaunchTarget,
        SlicesListed,
        SliceCreated,
        Slice,
        SliceStarted,
        SliceStopped,
        SliceDeleted,
        SliceProviderAuthImported,
        SliceProviderAuthRemoved,
        SliceDisplayEndpoint,
        SliceLogs,
        SliceStateSaved,
        SliceStateStatus,
        SliceStateReset,
        SliceBackupCreated,
        SliceBackupRestored,
        RemoteMachinesListed,
        RemoteMachineKernelsListed,
        FreshRemoteMachineKernelsObserved,
        RoomListSessionsListed,
        RoomListSnapshot,
        PaneFeed,
        PersonInbox,
        InboxCards,
        PersonContacts,
        PersonDocSynced,
        LocalUiStateSnapshot,
        LocalUiStateSaved,
        PersonAssetChunk,
        PersonAssetWritten,
        NotificationSubscriptions,
        NotificationSubscriptionTested,
        NotificationTrace,
        ExternalProviderSessionsListed,
        ExternalProviderSessionsRefreshed,
        ExternalProviderSessionImported,
        ExternalProviderAgentImported,
        WorkspaceDirectoriesSearched,
        WorkspaceDirectoryCreated,
        WorkspaceWorktreesListed,
        WorkspaceWorktreeCreated,
        WorkspaceWorktreeDeleted,
        WorkspaceGitOverview,
        WorkspaceFilesListed,
        WorkspaceFileContent,
        WorkspaceFileContentNotModified,
        AgentUtilityCompleted,
        WorkspaceCommitMessageGenerated,
        WorkspaceGitActionCompleted,
        RemoteMachineApproved,
        RemoteMachineForgotten,
        TerminalsListed,
        PairedClientsListed,
        PairedClientRecorded,
        PairedClientRevoked,
        ProviderAuthStatus,
        ProviderLoginInputSent,
        ProviderLoginVaultEntrySent,
        ProviderLoggedOut,
        ProviderUsageSnapshot,
        AgentUsageSnapshot,
        UsageAlertUpdated,
        ProviderAccountProfilesListed,
        ProviderAccountProfile,
        ProviderAccountProfileRemoved,
        ProviderAccountProfileDataDeleted,
        ProviderAccountCredentialStored,
        ProviderAccountCopied,
        VaultEntryCopied,
        ProviderAccountCopyWaiting,
        ProviderAccountCopyOffers,
        ProviderAccountPortabilityPreflightPassed,
        SessionProcessesStopped,
        SessionProcessStartedNow,
        SessionProcessRemoteStarted,
        RemoteJobPolicy,
        ProviderProcessesListed,
        ProviderProcessesTornDown,
        SessionUsage,
        SessionHistoryOutline,
        SessionHistoryBlobContent,
        SessionHistoryBlobContents,
        AgentTranscriptPeek,
        AgentTranscriptEntryPage,
        PromptInputHistory,
        PromptInputHistoryRecorded,
        PromptSettingsListed,
        PromptSetting,
        PromptSettingPreview,
        PromptSettingsReset,
        AgentTriggerInvoked,
        AgentTriggerVisitorOpened,
        AgentVisitorAccessRead,
        AgentTriggerTranscript,
        AgentTriggerReplyRead,
        AgentTriggerHttpOptionsRead,
        AgentTriggerCreated,
        AgentTriggerUpdated,
        AgentTriggerDeleted,
        TriggerDeliveryResent,
        RecallEvents,
        SemanticRecallEvents,
        RuntimeNotices,
        AgentReleaseNotes,
        ComponentUpdates,
        KernelRestarting,
        AccountJoin,
        KernelAccessDecisionResponded,
        InteractionResponded,
        DeploymentCredentialEnrollmentArmed,
        PromptSubmitted,
        PromptsSubmitted,
        PromptCompleted,
        PromptCancelled,
        NothingToStop,
        StopScopeChanged,
        QueuedPromptSteered,
        QueuedPromptCancelled,
        QueuedPromptUpdated,
        SessionConfigUpdated,
        AgentConfigUpdated,
        TerminalResized,
        TerminalInputSent,
        TerminalOutput,
        RunCommand,
        DirectoryTreeRead,
        FileRead,
        FileEdited,
        GitInspected,
        ScreenshotCaptured,
        FileTransferred,
        SessionEnded,
        SessionDeleted,
        KernelDeleted,
        SessionAliased,
        SessionAliasSuggested,
        RoomSetupUpdated,
        AgentAliased,
        AgentProfileUpdated,
        AgentSettings,
        AgentDeadline,
        AgentTree,
        AgentSpawned,
        AgentsSpawned,
        TurnUndone,
        AgentForked,
        AgentMovedToRemote,
        AgentMovedToLocal,
        AgentMoveAborted,
        RemoteExtensionManifestSynced,
        HomeExtensionAuditListed,
        SliceAuditListed,
        AgentHidden,
        SubAgentsHidden,
        AgentParentChanged,
        AgentDestroyed,
        FinishedAgentsDeleted,
        AgentFocused,
        AgentOutputSeenAcknowledged,
        AgentFocusCycled,
        AgentExtensionGranted,
        AgentExtensionRevoked,
        AgentsListed,
        WorkflowCreated,
        AgentWorkflowCreated,
        WorkflowCodeValidated,
        WorkflowCodeApplied,
        WorkflowCodeRun,
        WorkflowRegistryListed,
        WorkflowRegistryEntry,
        WorkflowRegistryEntryAdded,
        WorkflowRegistryEntryDeleted,
        WorkflowRegistryEntryLoaded,
        WorkflowRegistryEntryRun,
        WorkflowCodeArtifactCreated,
        WorkflowCodeArtifactUpdated,
        WorkflowCodeSourceBound,
        WorkflowCodeRebuildPreview,
        WorkflowCodeSourceRebuilt,
        WorkflowCodeSourceUpdatePreview,
        WorkflowCodeSourceUpdated,
        WorkflowCodeArtifact,
        WorkflowCodeArtifactsListed,
        WorkflowCodeArtifactDeleted,
        WorkflowCodeArtifactExported,
        WorkflowCodeArtifactImported,
        WorkflowCodePackageExported,
        WorkflowCodePackageImported,
        WorkflowCodeSourceExported,
        WorkflowAliased,
        WorkflowResponsibleSet,
        WorkflowRunAttentionCleared,
        WorkflowsListed,
        WorkflowResolved,
        WorkflowPublicationCreated,
        WorkflowPublicationsListed,
        EventGeneratorCatalogPage,
        EventGeneratorDetail,
        EventGeneratorEventsPage,
        EventGeneratorResourcesPage,
        EventConnectionsPage,
        EventConnection,
        EventConnectionResourcesPage,
        EventConnectionTested,
        EventConnectionEvents,
        EventConnectionEventReplayed,
        EventConnectionDependencies,
        EventConnectionRemoved,
        EventDeliveryStatus,
        WorkflowPublication,
        WorkflowPublicationPackageExported,
        WorkflowPublicationDisabled,
        WorkflowPublicationRuntimeControlled,
        WorkflowPublicationDeploymentBound,
        WorkflowPublicationEndpointRegistered,
        WorkflowPublicationMaterialized,
        WorkflowPublicationRuntimeActivated,
        WorkflowDesignOpAccepted,
        WorkflowDesignOpRejected,
        WorkflowEndpointCreated,
        WorkflowEndpointAliased,
        WorkflowEndpointBound,
        WorkflowNodeAdded,
        WorkflowNodeRemoved,
        WorkflowNodeInstructionsUpdated,
        WorkflowNodeCanCompleteRunUpdated,
        WorkflowNodeCanEmitIntermediateOutputUpdated,
        WorkflowNodeWaitForAllInputsUpdated,
        WorkflowNodeIntermediateOutputSchemaUpdated,
        WorkflowNodeMaxTurnsUpdated,
        WorkflowEdgeAdded,
        WorkflowEdgeRemoved,
        WorkflowCanvasLayoutUpdated,
        WorkflowRunInvoked,
        WorkflowPromptEnqueued,
        WorkflowGateModuleStored,
        WorkflowGateTested,
        WorkflowGateState,
        WorkflowGateEntries,
        WorkflowEntryAccepted,
        WorkflowRunsListed,
        WorkflowRun,
        WorkflowRunCancelled,
        WorkflowRunPaused,
        WorkflowRunResumed,
        WorkflowWatchdogCreated,
        WorkflowWatchdogsListed,
        WorkflowWatchdogUpdated,
        WorkflowWatchdogRemoved,
        WorkflowScheduleCreated,
        WorkflowSchedulesListed,
        WorkflowScheduleUpdated,
        WorkflowScheduleRemoved,
        WorkflowSchedulePreviewed,
        WorkflowFlushContextUpdated,
        WorkflowRunOutputSchemaUpdated,
        WorkflowPromptQueuesListed,
        WorkflowPromptQueueCreated,
        WorkflowPromptQueueUpdated,
        WorkflowPromptQueueRemoved,
        QueuedWorkflowPromptsListed,
        QueuedWorkflowPromptUpdated,
        QueuedWorkflowPromptRemoved,
        WorkflowPromptQueueCleared,
        WorkflowHandoffValidated,
        WorkflowTurnAcknowledged,
    ],
}
pub fn project(response: LocalDaemonResponse) -> Result<LocalDaemonResponse, DaemonError> {
    let policy = response_policy(&response);
    let mut value = serde_json::to_value(response).map_err(|_| denied())?;
    project_response_body(&mut value, policy)?;
    serde_json::from_value(value).map_err(|_| denied())
}
pub fn project_response_value(value: &mut serde_json::Value) -> Result<(), DaemonError> {
    // MP-11: serde encodes unit variants as strings. Deserialize only this
    // closed shape and reuse the exhaustive typed policy rather than allowing
    // arbitrary strings to bypass classification.
    if value.is_string() {
        let response: LocalDaemonResponse =
            serde_json::from_value(value.clone()).map_err(|_| denied())?;
        return project_response_body(value, response_policy(&response));
    }
    let fields = value
        .as_object()
        .filter(|f| f.len() == 1)
        .ok_or_else(denied)?;
    let name = fields.keys().next().ok_or_else(denied)?;
    let policy = serialized_response_policy(name)?;
    project_response_body(value, policy)
}
pub fn project_response_body(
    value: &mut serde_json::Value,
    policy: ResponsePolicy,
) -> Result<(), DaemonError> {
    match policy {
        ResponsePolicy::Withhold => return Err(denied()),
        ResponsePolicy::Credential | ResponsePolicy::Public => {}
    }
    redact_secret_values(value);
    Ok(())
}
// Exact credential shapes only. Free-form terminal/history text and credential
// handles/references remain intact; raw configuration variants are withheld.
pub fn redact_secret_values(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(fields) => {
            // MP-11: provider login challenges are ephemeral human UI. A
            // session/interaction event must not bypass the opaque login reply
            // policy, including a title/message that repeats its auth URL.
            if fields.get("provider_login").is_some_and(|v| !v.is_null()) {
                fields.remove("provider_login");
                fields.remove("title");
                fields.remove("custom_choice");
                fields.remove("native_origin");
                fields.insert(
                    "message".into(),
                    "Provider login requires the host terminal".into(),
                );
                fields.insert("choices".into(), serde_json::json!([]));
            }
            if let Some(binding) = fields
                .get_mut("remote_execution")
                .and_then(|v| v.as_object_mut())
            {
                binding.remove("relay_token");
            }
            if let Some(injection) = fields.get_mut("injection").and_then(|v| v.as_object_mut()) {
                if injection.get("kind").and_then(|v| v.as_str()) == Some("header") {
                    injection.insert("value".into(), "[REDACTED]".into());
                }
            }
            if fields.contains_key("injection") && fields.contains_key("source") {
                if let Some(metadata) = fields.get_mut("metadata").and_then(|v| v.as_object_mut()) {
                    metadata.remove("vault_key");
                    metadata.remove("provider_run_id");
                }
            }
            for value in fields.values_mut() {
                redact_secret_values(value);
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                redact_secret_values(value);
            }
        }
        _ => {}
    }
}
