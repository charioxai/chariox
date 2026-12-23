// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
pub use api::{
    AccountAgentUsageShare, AccountUsageSummary, AgentConsumptionSummary, AgentContextUsage,
    AgentExecutionRoute, AgentModelUsage, AgentUsageSnapshot, GetAgentUsageSnapshotRequest,
    GetProviderUsageSnapshotRequest, ProviderUsageAccount, SetUsageAlertRequest, UsageAlertRule,
    UsageAlertTarget, UsageAlertUnit, UsageUnitKind,
};
pub use api::{
    AgentTranscriptEntryKind, AgentTranscriptEntryPage, AgentTranscriptEntryStatus,
    AgentTranscriptPeek, AgentTranscriptTitle, PeekAgentTranscriptRequest,
    ReadAgentTranscriptEntryRequest, DEFAULT_AGENT_PEEK_ENTRIES, DEFAULT_AGENT_PEEK_PAGE_CHARS,
    MAX_AGENT_PEEK_ENTRIES, MAX_AGENT_PEEK_PAGE_CHARS,
};
pub use api::{
    AppNotificationRule, AppNotificationRuleEntry, GetPersonInboxRequest, InboxCardAction,
    InboxCardActionRun, InboxCardChange, InboxCardEntry, InboxCardFilter, InboxSection,
    ListInboxCardsRequest, PersonInboxCard, PersonInboxCardBody, PersonInboxCardOriginInfo,
    PersonInboxCardOriginKind, PersonInboxDelivery, PersonInboxItemTarget, PersonInboxNotice,
    PersonInboxNoticeAction, PersonInboxNoticeOrigin, PersonInboxOrigin, PersonInboxPriority,
    SetAppNotificationRuleRequest, SetInboxCardStateRequest, SetInboxMuteRequest,
    BUILTIN_MAIL_APP_ID, BUILTIN_MESSAGES_APP_ID, BUILTIN_PHONE_APP_ID,
};
pub use api::{
    ApplyComponentUpdateRequest, ComponentId, ComponentUpdateEntry, ComponentUpdateStatus,
    InstallMethod, ListComponentUpdatesRequest, SkipComponentUpdateRequest,
};
pub use api::{
    AttachWorkflowNotificationRequest, DetachWorkflowNotificationRequest,
    ListWorkflowNotificationsRequest, NotificationOptionValue, NotificationSourceKind,
    NotificationSourceOption, NotificationTraceOutcome, RegisterWorkflowNotificationSourceRequest,
    WorkflowNotificationAck, WorkflowNotificationDiagnostic, WorkflowNotificationEnvelope,
    WorkflowNotificationSource, WorkflowNotificationSourceSummary,
    WorkflowNotificationSubscription, WorkflowNotificationTargetKind, NOTIFICATION_RETENTION_MS,
};
pub use api::{CreatedResource, CreatedResourceState, ResourceRevokeMethod};
pub use api::{
    GetPaneFeedRequest, PaneCard, PaneCardChoice, PaneCardReply, PaneFeed, PaneIdentity,
    PaneNotice, PaneSettings, PaneState, PaneStripe, ReportPaneSettingsRequest,
};
pub use api::{
    GetRemoteJobPolicyRequest, JobCommand, JobMachineOffer, JobMachineRate, JobMachineTarget,
    JobNeeds, JobOutcome, JobPlacement, JobRanOn, JobResult, JobResultSummary, JobView,
    OffloadPolicy, RemoteJobEstimate, RemoteJobPlacement, RemoteJobPolicy, RunJobRequest,
    RunSessionProcessRemotelyRequest, SetRemoteJobPolicyRequest,
};
pub use api::{
    ListNotificationSubscriptionsRequest, NotificationSubscriptionChange,
    NotificationSubscriptionHealth, NotificationSubscriptionRow, NotificationTraceLine,
    NotificationTraceTurn, PersonResponsibilityRow, ReadNotificationTraceRequest,
    RemoveNotificationSubscriptionRequest, TestNotificationSubscriptionRequest,
    UpdateNotificationSubscriptionRequest,
};
pub use api::{
    LocalUiDesk, LocalUiPromptAttachment, LocalUiPromptDraft, LocalUiStatePayload,
    ReadLocalUiStateRequest, ReadPersonAssetRequest, SaveLocalUiStateRequest, SyncPersonDocRequest,
    WritePersonAssetRequest, LOCAL_UI_STATE_MAX_ATTACHMENT_BYTES, LOCAL_UI_STATE_MAX_DESKS,
    LOCAL_UI_STATE_MAX_DRAFTS, LOCAL_UI_STATE_MAX_TEXT_BYTES, LOCAL_UI_STATE_MAX_TOTAL_BYTES,
    PERSON_ASSETS_MAX_TOTAL_BYTES, PERSON_ASSET_CHUNK_BYTES, PERSON_ASSET_MAX_BYTES,
};
pub use api::{
    OwnerViewBrowser, OwnerViewLatency, OwnerViewPane, OwnerViewPaneTotals, OwnerViewPath,
    OwnerViewRequest, OwnerViewRows, OwnerViewSnapshot, OwnerViewSnapshotSource, OwnerViewViewer,
    OwnerViewViewerKind, OwnerViewWatcher,
};
mod api;
#[doc(hidden)]
pub use api::PeerSpawnOrigin;
pub use api::{
    AgentDeadline, AgentDeadlineState, AgentTree, AgentTreeNode, AgentTreeState, AgentTreeTotals,
    GetAgentDeadlineRequest, ListDescendantsRequest, SetAgentDeadlineRequest,
};
pub use api::{
    CaptureVisibleRegionRequest, ScreenshotRegion, ScreenshotSurface, VisibleRegionCapture,
};
mod client;
mod harness;
pub(crate) mod ipc;
pub use ipc::LocalIpcListener;
pub(crate) mod provider_requests;
#[cfg(test)]
pub(crate) mod test_support;

pub(crate) use api::redact_client_response_value;
pub use api::PreflightProviderAccountPortabilityRequest;
pub use api::{
    deployment_credential_enrollment_interaction_id,
    deployment_credential_enrollment_service_subject, AppPackageUploadPhase,
    AppPackageUploadRequest, AppPackageUploadSummary, BeginAppPackageUploadRequest,
    PutAppPackageUploadChunkRequest,
};
pub use api::{
    AbortMetaagentTaskRequest, AckMetaagentEventsRequest, AckWorkflowTurnRequest,
    AcknowledgeAgentOutputSeenRequest, ActivateWorkflowPublicationRuntimeRequest,
    AddWorkflowEdgeRequest, AddWorkflowNodeRequest, AddWorkflowRegistryEntryFromWorkflowRequest,
    AddWorkflowRegistryEntryRequest, AgentSubstituteAction, AgentTriggerHttpBody,
    AgentTriggerInvocation, AgentTriggerReply, AgentTriggerSourceRequest, AgentUtilityInput,
    AgentUtilityKind, AgentUtilityOutput, AgentUtilityResult, AliasAgentRequest,
    AliasSessionRequest, AliasWorkflowEndpointRequest, AliasWorkflowRequest, AnswerUiActionRequest,
    AppendNativeProviderOutputBatchItem, AppendNativeProviderOutputBatchRequest,
    AppendNativeProviderOutputRequest, ApplyWorkflowCodeArtifactRequest, ApplyWorkflowCodeRequest,
    ApplyWorkflowDesignOpRequest, ApprovalPasskey, ApproveRemoteMachineRequest,
    ArchiveProjectRequest, ArchivedSessionSummary, ArmDeploymentCredentialEnrollmentRequest,
    AssistantActivity, AssistantChoices, AssistantThread, AssistantView, AssistantsRequest,
    AssistantsResult, AttachSessionViewRequest, AttachToSessionRequest, AttachWorkspaceLinkRequest,
    BatchOperationFailure, BindWorkflowCodeSourceRequest, BindWorkflowEndpointRequest,
    BindWorkflowPublicationDeploymentRequest, BrowseEventGeneratorCategoryRequest,
    BrowseEventGeneratorEventsRequest, CancelActivePromptRequest, CancelAgentTaskRequest,
    CancelAgentWaitRequest, CancelAgentWakeRequest, CancelProviderLoginRequest,
    CancelQueuedPromptRequest, CancelRoomEnvironmentActionRequest, CancelWorkflowRunRequest,
    CaptureScreenshotCapabilityRequest, CheckProjectEnvironmentRequest,
    ClearWorkflowPromptQueueRequest, ClearWorkflowRunAttentionRequest, ClientCatalogRevisions,
    ClientCatalogSnapshot, CloudRelayLoginPoll, CloudRelayLoginPollStatus, CloudRelayLoginStart,
    CloudRelayProfile, CloudRelayRuntimeToken, CloudRelayStatusRequest, CommandTarget,
    CommitWorkspaceChangesRequest, CompletePromptRequest, ConfigureRelayIssuerRequest,
    ConfigureRelayRequest, ConnectCloudRelayRequest, ControlRoomWorkflowRunsRequest,
    ControlWorkflowPublicationRuntimeRequest, CopyProviderAccountFromKernelRequest,
    CopyProviderAccountToKernelRequest, CopyVaultEntryToKernelRequest, CreateAgentTriggerRequest,
    CreateAgentWorkflowRequest, CreatePairingInviteRequest, CreateProjectRequest,
    CreateSessionInviteRequest, CreateSliceBackupRequest, CreateSliceRequest,
    CreateTerminalPairingLinkRequest, CreateWorkflowCodeArtifactRequest,
    CreateWorkflowEndpointRequest, CreateWorkflowPromptQueueRequest,
    CreateWorkflowPublicationRequest, CreateWorkflowRequest, CreateWorkflowScheduleRequest,
    CreateWorkflowWatchdogRequest, CreateWorkspaceDirectoryRequest, CreateWorkspaceLinkRequest,
    CreateWorkspaceWorktreeRequest, CredentialEnrollmentCallback,
    CredentialEnrollmentInteractionStatus, CycleAgentFocusRequest, DeleteAgentTriggerRequest,
    DeleteCredentialSecretRequest, DeleteFinishedAgentsRequest, DeleteKernelRequest,
    DeleteProjectRequest, DeleteSessionRequest, DeleteWorkflowCodeArtifactRequest,
    DeleteWorkflowRegistryEntryRequest, DeleteWorkspaceWorktreeRequest, DestroyAgentRequest,
    DetachFromSessionRequest, DetachWorkspaceLinkRequest, DisableWorkflowPublicationRequest,
    DismissRoomSetupRequest, DraftProjectEnvironmentRequest, EditFileCapabilityRequest,
    EndSessionRequest, EnvironmentEntryKind, EnvironmentEntryRef, EnvironmentOperationEntry,
    EnvironmentOperationEntryState, EnvironmentOperationKind, EnvironmentOperationState,
    EnvironmentOperationView, EnvironmentProposal, EnvironmentProposalChange,
    EnvironmentProposalEvidence, EnvironmentProposalField, EventCatalogCategory, EventCatalogFacet,
    EventCatalogFacetValue, EventConnectedResource, EventConnection, EventConnectionAuthorization,
    EventConnectionDependency, EventConnectionLifecycleState, EventConnectionPage,
    EventConnectionScope, EventConnectionStatus, EventDeliveryStatus,
    EventGeneratorActionDefinition, EventGeneratorAuthorizationFlow, EventGeneratorCatalogDetail,
    EventGeneratorCatalogPage, EventGeneratorCatalogSummary, EventGeneratorEventDefinition,
    EventGeneratorEventPage, EventGeneratorParty, EventGeneratorResource,
    EventGeneratorResourcePage, ExportDebugBundleRequest, ExportWorkflowCodeArtifactRequest,
    ExportWorkflowCodePackageRequest, ExportWorkflowCodeSourceRequest,
    ExportWorkflowPublicationPackageRequest, ExtensionKind, ExtensionPresence,
    ExternalProviderSessionCapabilities, ExternalProviderSessionPage,
    ExternalProviderSessionRecord, FinishedCleanupAgent, FocusAgentRequest,
    ForgetRemoteMachineRequest, ForkAgentRequest, GenerateWorkspaceCommitMessageRequest,
    GetAgentSettingsRequest, GetClientCatalogSnapshotRequest, GetConnectorAdapterRequest,
    GetConnectorRequest, GetCredentialRequest, GetCredentialVaultStatusRequest,
    GetDaemonHealthRequest, GetEnvironmentRequest, GetEventConnectionRequest,
    GetEventDeliveryStatusRequest, GetEventGeneratorCatalogLandingRequest,
    GetEventGeneratorDetailRequest, GetMachineRoomResourcesRequest,
    GetManagedContextLaunchTargetRequest, GetManagedContextTransferStatusRequest,
    GetMcpServerRequest, GetMetaagentTurnBlobRequest, GetMetaagentTurnOverviewRequest,
    GetProjectEnvironmentRequest, GetPromptInputHistoryRequest, GetPromptSettingRequest,
    GetProviderAuthStatusRequest, GetProviderCatalogRequest, GetProviderCommandCatalogsRequest,
    GetProviderLoginStatusRequest, GetProviderRunRequest, GetRoomEnvironmentEventsRequest,
    GetRoomEnvironmentResourceInventoryRequest, GetRoomEnvironmentStateRequest,
    GetRoomEnvironmentTabAccessibilityRequest, GetRoomListSnapshotRequest, GetScriptRequest,
    GetSessionHistoryBlobContentRequest, GetSessionHistoryBlobContentsRequest,
    GetSessionHistoryOutlineRequest, GetSessionStateRequest, GetSessionUsageRequest,
    GetSliceDisplayEndpointRequest, GetSliceLogsRequest, GetTerminalCommandCatalogRequest,
    GetUserConfigRequest, GetUserConfigSchemaRequest, GetWorkflowCodeArtifactRequest,
    GetWorkflowPublicationRequest, GetWorkflowRegistryEntryRequest, GetWorkflowRunRequest,
    GetWorkspaceFileContentRequest, GetWorkspaceGitOverviewRequest,
    GetWorkspaceLiveSyncStatusRequest, GrantAgentExtensionRequest, HideAgentRequest,
    HideSubAgentsRequest, ImportExternalProviderAgentRequest, ImportExternalProviderSessionRequest,
    ImportMcpServersRequest, ImportProjectEnvironmentEntriesRequest,
    ImportProviderCapabilitiesRequest, ImportSliceProviderAuthRequest,
    ImportWorkflowCodeArtifactRequest, ImportWorkflowCodePackageRequest,
    InspectGitCapabilityRequest, InstallEventConnectionRequest, InstallMcpServerRequest,
    InvokeAgentTriggerRequest, InvokeWorkflowEndpointRequest, IssueCloudRelayClientTokenRequest,
    IssueRelayClientTokenRequest, JoinPairingInviteRequest, JoinSessionInviteRequest,
    JoinTerminalPairingLinkRequest, KeptCleanupAgent, KernelClientConnection,
    KernelFileWatchParams, KernelResourceRefusal, KernelResourceWatch,
    KernelRuntimeIdentityObservationAcknowledgement, KernelRuntimeProcessIdentity,
    LaunchProviderRunRequest, LaunchProviderRunsRequest, ListAgentsRequest,
    ListArchivedSessionsRequest, ListConnectorAdaptersRequest, ListConnectorsRequest,
    ListCredentialsRequest, ListEnvironmentsRequest, ListEventConnectionDependenciesRequest,
    ListEventConnectionEventsRequest, ListEventConnectionResourcesRequest,
    ListEventConnectionsRequest, ListEventGeneratorResourcesRequest,
    ListExternalProviderSessionsRequest, ListFinishedRoomWorkRequest,
    ListHomeExtensionAuditRequest, ListMcpServersRequest, ListMetaagentEventsRequest,
    ListPairedClientsRequest, ListProjectsRequest, ListPromptSettingsRequest,
    ListProviderAccountCopyOffersRequest, ListProviderAccountProfilesRequest,
    ListProviderProcessesRequest, ListQueuedWorkflowPromptsRequest,
    ListRemoteMachineKernelsRequest, ListRemoteMachinesRequest,
    ListRoomEnvironmentActionHistoryRequest, ListRoomListSessionsRequest, ListScriptsRequest,
    ListSessionMembersRequest, ListSessionsRequest, ListSliceAuditRequest, ListSlicesRequest,
    ListTerminalsRequest, ListWorkflowCodeArtifactsRequest, ListWorkflowPromptQueuesRequest,
    ListWorkflowPublicationsRequest, ListWorkflowRegistryRequest, ListWorkflowRunsRequest,
    ListWorkflowSchedulesRequest, ListWorkflowWatchdogsRequest, ListWorkflowsRequest,
    ListWorkspaceFilesRequest, ListWorkspaceLinksRequest, ListWorkspaceWorktreesRequest,
    LoadWorkflowRegistryEntryRequest, LocalDaemonRequest, LocalDaemonResponse,
    LockCredentialVaultRequest, LogoutCloudRelayRequest, LogoutProviderRequest,
    ManageCredentialVaultRequest, ManagedContextDevelopmentLaunchTarget,
    ManagedContextLaunchTarget, ManagedContextOutboundImportReceipt,
    ManagedContextOutboundOperationPhase, ManagedContextOutboundOperationStatus,
    ManagedContextProjectLaunchTarget, ManagedContextRepositoryLaunchTarget,
    ManagedContextTransferTarget, ManagedContextTransferTicket,
    MaterializeWorkflowPublicationRequest, MoveAgentToLocalRequest, MoveAgentToRemoteRequest,
    NativeProviderInteractionResolution, ObserveEventConnectionAuthorizationRequest,
    ObserveKernelRuntimeIdentityRequest, OfflineMachineRecord, OwnerVaultActivity,
    OwnerVaultRequest, OwnerVaultResult, PairedClientRecord, PairingInviteIntent,
    PairingInviteRecord, PairingJoinRecord, PauseMetaagentTaskRequest, PauseWorkflowRunRequest,
    PollCloudRelayLoginRequest, PollRuntimeNoticesRequest, PreviewPromptSettingRequest,
    PreviewWorkflowScheduleRequest, PrivilegedRunOutcome, ProjectEnvironmentExtension,
    ProjectEnvironmentExtensionView, ProjectEnvironmentFilePath,
    ProjectEnvironmentFilePresenceKind, ProjectEnvironmentFileView, ProjectEnvironmentSecretName,
    ProjectEnvironmentSecretSource, ProjectEnvironmentSecretView, ProjectEnvironmentSetupField,
    ProjectEnvironmentSetupState, ProjectEnvironmentView, PromptBatchSubmissionResult,
    PromptInputHistoryEntry, PromptInputHistoryEntryKind, PromptReceipt, PromptSettingVersion,
    ProviderAccountTransferProfile, ProviderAccountTransferSelection,
    ProviderCapabilityImportDuplicate, ProviderCapabilityImportEntry,
    ProviderCapabilityImportReport, ProviderCapabilityImportSummary, ProviderLoginProcessState,
    ProviderLoginStatus, ProviderRunBatchLaunchResult, PumpTerminalOutputRequest,
    QueryRecallRequest, ReadAgentTriggerHttpOptionsRequest, ReadAgentTriggerReplyRequest,
    ReadAgentTriggerTranscriptRequest, ReadDirectoryTreeCapabilityRequest,
    ReadFileCapabilityRequest, ReadMetaagentEventRequest, ReadRoomEnvironmentClipboardRequest,
    RebuildWorkflowCodeSourceRequest, ReconnectEventConnectionRequest, RecordPairedClientRequest,
    RecordPromptInputHistoryRequest, RefreshEventConnectionRequest,
    RefreshExternalProviderSessionsRequest, RegisterConnectorAdapterRequest,
    RegisterConnectorRequest, RegisterCredentialRequest, RegisterEnvironmentRequest,
    RegisterScriptRequest, RegisterUiSurfaceRequest, RegisterWorkflowPublicationEndpointRequest,
    RelayClientToken, RelayClientTokenScope, RelayIssuerKeyRecord, RelayIssuerRecord,
    RelayIssuerStatusRequest, RelayIssuerStep, RelayRegistrationRefusal, RelayStatus,
    RelayStatusRequest, ReleaseRoomEnvironmentInputRequest, RemoteEnvironmentOperationRequest,
    RemoteMachineInventory, RemoteMachineKernel, RemoteMachinePresence, RemoteMachineRecord,
    RemoteMachineTrustStatus, RemoveConnectorAdapterRequest, RemoveConnectorRequest,
    RemoveCredentialRequest, RemoveEnvironmentRequest, RemoveEventConnectionRequest,
    RemoveQueuedWorkflowPromptRequest, RemoveScriptRequest, RemoveSliceProviderAuthRequest,
    RemoveWorkflowEdgeRequest, RemoveWorkflowNodeRequest, RemoveWorkflowPromptQueueRequest,
    RemoveWorkflowScheduleRequest, RemoveWorkflowWatchdogRequest, RenameProjectRequest,
    ReplayEventConnectionEventRequest, RequestCredentialEnrollmentInteractionRequest,
    RequestNativeProviderTurnInteractionRequest, RequestRoomEnvironmentInputTakeoverRequest,
    ResendTriggerDeliveryRequest, ResetAllPromptSettingsRequest, ResetPromptSettingRequest,
    ResizeTerminalRequest, ResolveEnvironmentProposalRequest, ResolveKernelClientConnectionRequest,
    ResolveSessionRequest, ResolveWorkflowRequest, RespondToHandoffRequest,
    RespondToInteractionRequest, RestoreProjectRequest, RestoreSessionRequest,
    RestoreSliceBackupRequest, ResumeMetaagentTaskRequest, ResumeWorkflowRunRequest,
    RetryRoomEnvironmentRequest, RetryRoomSetupRequest, RevokeAgentExtensionRequest,
    RevokePairedClientRequest, RevokeSessionInviteRequest, RoomEnvironmentAccessibilityNode,
    RoomEnvironmentBrowserHistoryAction, RoomEnvironmentBrowserTabAction,
    RoomEnvironmentClipboardText, RoomEnvironmentContentRect, RoomEnvironmentHumanAction,
    RoomEnvironmentHumanBrowserAction, RoomEnvironmentKeyboardInput, RoomEnvironmentPointerButton,
    RoomEnvironmentPointerPositionRequest, RoomEnvironmentResourceInventory,
    RoomEnvironmentTabAccessibility, RoomEnvironmentTabDisplayBinding,
    RoomEnvironmentViewportRequest, RoomListAgentRuntimePlacement, RoomListAgentSummary,
    RoomListGitCredentialSummary, RoomListItemActivitySummary, RoomListLaunchTarget,
    RoomListProjectSummary, RoomListSessionActivitySummary, RoomListSessionPage,
    RoomListSessionSummary, RoomListSnapshot, RoomListWorkflowEdgeSummary,
    RoomListWorkflowEndpointSummary, RoomListWorkflowNodeSummary, RoomListWorkflowSummary,
    RoomWorkflowRunAction, RoomWorkflowRunControlOutcome, RoomWorkflowRunControlResult,
    RunAgentUtilityRequest, RunCommandOperation, RunCommandRequest, RunCommandResult,
    RunProjectEnvironmentSetupRequest, RunRemoteProjectEnvironmentSetupRequest,
    RunWorkflowCodeArtifactRequest, RunWorkflowCodeRequest, RunWorkflowRegistryEntryRequest,
    SaveProjectEnvironmentRequest, SealCredentialVaultKeyRequest,
    SearchEventGeneratorCatalogRequest, SearchMetaagentCommandsRequest, SearchRecallRequest,
    SearchWorkspaceDirectoriesRequest, SemanticRecallMatch, SemanticRecallSearchUtilityInput,
    SemanticSearchRecallMode, SemanticSearchRecallRequest, SendProviderLoginInputRequest,
    SendProviderLoginVaultEntryRequest, SendTerminalInputRequest, SessionHistoryBlobContentPage,
    SessionHistoryOutlineAgent, SessionHistoryOutlineBlob, SessionHistoryOutlineCursor,
    SessionHistoryOutlineDeltaCursor, SessionHistoryOutlineDeltaItem,
    SessionHistoryOutlineSummaryDelta, SessionHistoryOutlineTurn, SessionHistoryOutlineTurnDelta,
    SessionHistoryOutlineTurnLifecycle, SessionInviteRecord, SetAgentParentRequest,
    SetCredentialSecretRequest, SetCredentialVaultUnlockAtStartRequest, SetMachineNameRequest,
    SetProjectEnvironmentSecretRequest, SetProjectPinnedRequest,
    SetProviderAccountCredentialRequest, SetRoomBrowserBarRequest, SetRoomPinnedRequest,
    SetUserConfigValueRequest, SetWorkflowFlushContextRequest,
    SetWorkflowNodeCanCompleteRunRequest, SetWorkflowNodeCanEmitIntermediateOutputRequest,
    SetWorkflowNodeIntermediateOutputSchemaRequest, SetWorkflowNodeMaxTurnsRequest,
    SetWorkflowNodeWaitForAllInputsRequest, SetWorkflowResponsibleRequest,
    SetWorkflowRunOutputSchemaRequest, SetWorkflowScheduleEnabledRequest,
    SetWorkflowWatchdogEnabledRequest, SetWorkspaceLiveSyncModeRequest, SettingsApplies,
    ShowWorkspaceLinkRequest, SliceCreateBase, SliceRefRequest, SliceStateResetRequest,
    SliceStateSaveMode, SliceStateSaveRequest, SliceStateSaveScope, SliceStateStatusRequest,
    SpawnAgentRequest, SpawnAgentsRequest, SpawnAgentsRequestItem, StartCloudRelayLoginRequest,
    StartEventGeneratorAuthorizationRequest, StartManagedContextTransferRequest,
    StartProviderLoginRequest, StartRoomEnvironmentRequest, StartSessionProcessNowRequest,
    StartSliceProviderLoginRequest, SteerActivePromptRequest, SteerQueuedPromptRequest,
    StopRoomEnvironmentRequest, StopSessionProcessesRequest, StoreTransferredFileCapabilityRequest,
    SubmitPromptRequest, SubmitPromptsRequest, SubmitPromptsRequestItem,
    SubmitRoomEnvironmentActionRequest, SubmitRoomEnvironmentBrowserActionRequest,
    SuggestSessionAliasRequest, SyncRemoteExtensionManifestRequest,
    TeardownProviderProcessesRequest, TerminalCommandCatalog,
    TerminalCommandCatalogExecutionTarget, TerminalCommandCatalogNode,
    TerminalCommandCatalogNodeKind, TerminalCommandCatalogSurface, TerminalPairingLinkRecord,
    TerminalRecord, TerminalType, TestConnectorRequest, TestEventConnectionRequest, TurnUndoResult,
    UiActionAgent, UiSurfaceKind, UndoTurnRequest, UninstallMcpServerRequest,
    UnlockCredentialVaultRequest, UnregisterUiSurfaceRequest, UnsetUserConfigValueRequest,
    UpdateAgentConfigRequest, UpdateAgentProfileRequest, UpdateAgentSubstitutesRequest,
    UpdateAgentTriggerRequest, UpdateMcpServerRequest, UpdateMetaagentTaskRequest,
    UpdateProjectWorkspacesRequest, UpdatePromptSettingRequest, UpdateProviderRunSelectionRequest,
    UpdateQueuedPromptRequest, UpdateQueuedWorkflowPromptRequest,
    UpdateRoomEnvironmentPointerRequest, UpdateRoomEnvironmentViewportRequest,
    UpdateSessionConfigRequest, UpdateUiStateRequest, UpdateWorkflowCanvasLayoutRequest,
    UpdateWorkflowCodeArtifactRequest, UpdateWorkflowCodeSourceFromWorkflowRequest,
    UpdateWorkflowNodeInstructionsRequest, UpdateWorkflowPromptQueueRequest,
    UpsertConnectorRequest, UpsertCredentialRequest, UsageLimitStopAction,
    UserConfigMutationEffect, UserConfigProviderReloadSummary, ValidateScriptRequest,
    ValidateWorkflowCodeRequest, ValidateWorkflowHandoffRequest, VaultPassphrase,
    VaultUnlockDuration, VaultUnlockOptions, VaultUnlockSurface, WatchKernelResourcesRequest,
    WorkflowCodePackageExportTarget, WorkflowCodeSourceExportTarget, WorkflowDesignEdge,
    WorkflowDesignEdgePatch, WorkflowDesignEndpoint, WorkflowDesignEndpointPatch,
    WorkflowDesignNode, WorkflowDesignNodePatch, WorkflowDesignOp, WorkflowDesignOpForwarded,
    WorkflowDesignPoint, WorkflowDesignSchemaPatch, WorkflowDesignWorkflow,
    WorkflowDesignWorkflowPatch, WorkflowGateAction, WorkflowGateRequest,
    WorkflowPublicationPackageFile, WorkflowPublicationRuntimeAction, WorkflowPublicationSnapshot,
    WorkflowPublicationSourceSessionSnapshot, WorkflowResponsibleTarget, WorkflowSchedulePreview,
    WorkspaceCommitMessageUtilityInput, WorkspaceDirectoryGitSummary, WorkspaceFileContent,
    WorkspaceGitActionResult, WorkspaceGitChangeTotals, WorkspaceGitCompareRef,
    WorkspaceGitFileChange, WorkspaceGitOverview, WorkspaceLiveSyncConflictSummary,
    WorkspaceLiveSyncFooterState, WorkspaceLiveSyncGroupStatus, WorkspaceLiveSyncIgnoreStatus,
    WorkspaceLiveSyncStatus, WorkspaceLiveSyncTargetState, WorkspaceLiveSyncTargetStatus,
    WorkspaceRepoFileEntry, WorkspaceRepoFileListing, WorkspaceWorktreeRecord,
    DEPLOYMENT_CREDENTIAL_ENROLLMENT_SERVICE_SUBJECT_PREFIX, LOCAL_DAEMON_PROTOCOL_VERSION,
    PASSKEY_REMEMBER_MAX_MINUTES, RUNTIME_CONTROL_CAPABILITIES,
    SKILLS_REPOSITORY_UPDATE_CAPABILITY, SKILLS_V2_RUNTIME_CAPABILITY,
};
pub use api::{
    AcceptAppHostActionRequest, AnswerUserDomainInteractionRequest, AppAccountAuthKind,
    AppAccountEndpoint, AppAccountSummary, AppAgentPermissionSummary, AppAgentPromptDecision,
    AppAutomationStatus, AppAutomationSummary, AppCapabilityDecisionStatus,
    AppConfirmationPreviewRow, AppConnectionSummary, AppCredentialSummary, AppEventRoutingSummary,
    AppEventSummary, AppExternalFileInput, AppFileContents, AppFileGestureKind,
    AppFolderAccessMode, AppFolderGrantRequestSummary, AppFolderGrantStatus, AppFolderGrantSummary,
    AppFolderRequestPresentation, AppFrontendAsset, AppFrontendBundle, AppHostAction,
    AppInboxConnection, AppInboxRouteRequest, AppInboxRouteSummary, AppInstallationRequest,
    AppInstallationSummary, AppLogEntrySummary, AppOAuthBindOnComplete, AppOAuthBindingStatus,
    AppOAuthFlowStatus, AppOAuthFlowSummary, AppReleaseSummary, AppRequestErrorCode,
    AppSetInstallation, AppStandingSummary, AppUpdatePhase, AppUpdateSummary, AppViewChannelError,
    AppViewDraftRef, AppViewHandoffNotice, AppViewHandoffNoticeKind, AppViewPrepareReadyRequest,
    AppWorkerAction, AppWorkerPhase, AppWorkerRequest, AppWorkerSummary, CallUserAppViewRequest,
    CancelAppOAuthRequest, ClientAppViewDescriptor, ClientAppViewRequest, ClientAppViewResponse,
    ClientAppViewTier, ClientAppViewTrust, ClientAppViewVaultFieldKind,
    ConfigureAppAutomationRequest, ControlAppWorkerRequest, CreateAppInboxRouteRequest,
    DeclineAppFolderRequest, DeploymentAppsConsent, DeploymentAppsConsentStatus,
    DisableAppAutomationRequest, GetAppLogsRequest, GetAppOAuthStatusRequest, GetAppSetRequest,
    GetAppViewOperationRequest, GrantAppAccountRequest, GrantAppConnectionRequest,
    GrantAppFileRequest, GrantAppFolderRequest, GrantAppStandingRequest,
    InspectAppConfirmationInputRequest, InspectAppViewRequest, ListAppAutomationsRequest,
    ListAppFolderGrantsRequest, ListAppInstallationsRequest, ListUserAppViewsRequest,
    OpenAppExternalFilesRequest, OpenAppViewRequest, OpenUserAppViewRequest,
    PauseAppAutomationRequest, PrepareDeploymentAppsRequest, PreviewDeploymentAppsRequest,
    RestoreAppDataSnapshotRequest, RevokeAppAccountRequest, RevokeAppAgentPermissionRequest,
    RevokeAppConnectionRequest, RevokeAppFileGrantsRequest, RevokeAppFolderGrantRequest,
    RevokeAppStandingRequest, SaveAppFileExportRequest, SetAppInboxRoutePausedRequest,
    SetAppViewPanelRequest, StartAppOAuthRequest, SubscribeUserAppViewsRequest,
    TestAppInboxRouteRequest, UninstallAppRequest, UserAppView, UserAppViewHost,
    UserAppViewRequest, APP_SET_SCHEMA,
};
pub use api::{
    AirplaneCommand, AirplaneState, BatteryState, BatteryWarning, BluetoothCommand,
    BluetoothDevice, BluetoothDeviceKind, BluetoothState, CameraActivity, CameraAgentPolicy,
    CameraCaptureMode, CameraCommand, CameraDevice, CameraFacing, CameraFlashMode, CameraMediaItem,
    CameraMediaKind, CameraPolicy, CameraPreviewFrame, CameraResolution, CameraResult,
    CameraSettings, CameraState, Contact, ContactEmail, ContactEmailLabel, ContactImportAction,
    ContactImportPreviewItem, ContactPhone, ContactPhoneLabel, ContactSummary, ContactsCommand,
    ContactsResult, DeviceArea, DeviceAreaStatus, DeviceAvailability, DeviceCommand, DeviceRequest,
    DeviceResult, DisplayCommand, DisplayState, LocationCommand, LocationPoint, LocationResult,
    LocationSource, LocationTrack, MobileAccessTechnology, MobileCommand, MobileRegistration,
    MobileState, NotChargingReason, NotificationsCommand, NotificationsState, PowerCommand,
    PowerState, RingerState, SimPin, SimPuk, SimState, SoundCommand, SoundDevice, SoundState,
    SoundTarget, WifiCommand, WifiNetwork, WifiSecurity, WifiState, BLUETOOTH_LINK_WAIT,
    BLUETOOTH_PAIR_ANSWER_WAIT, CAMERA_CAPTURE_WAIT, CONTACTS_LIST_LIMIT, CONTACTS_LIST_LIMIT_MAX,
    WIFI_JOIN_WAIT, WIFI_PASSWORD_WAIT,
};
pub use api::{
    AppConfirmationFrame, AppInstallPresentation, AppInstallPromptOperation, NEVER_EXPIRES_MS,
};
pub use api::{
    AppDevPushFailureCode, AppDevPushRequest, AppInstallOperationPhase, AppInstallOperationRequest,
    AppInstallOperationSummary, AppPublisherEnrollmentPhase, AppPublisherEnrollmentRequest,
    AppPublisherEnrollmentSummary, BeginAppDevPushRequest, BeginAppInstallRequest,
    BeginAppPublisherEnrollmentRequest, BeginAppUpdateRequest,
};
pub use api::{
    ApproveBrowserImportRequest, BrowserImportConsentStatus, BrowserImportSelection,
    BrowserImportSourceRequest, CancelBrowserImportRequest, PrepareBrowserImportRequest,
};
pub use api::{
    BindRoomEnvironmentSliceRequest, CaptureRoomEnvironmentScreenshotRequest,
    KernelTerminalRequest, ReadRoomEnvironmentScreenshotChunkRequest, RoomBrowserArtifactRequest,
    RoomEnvironmentScreenshotArtifact, RoomEnvironmentScreenshotChunk, RoomEnvironmentSliceBinding,
    RoomTerminalOperation, RoomTerminalRequest, RoomTerminalResult, UnavailableTerminals,
};
pub use api::{
    CallActor, CallAgentState, CallAgentStatus, CallAudioOwner, CallAudioRoute, CallAudit,
    CallCard, CallCommand, CallDefaultSystemPrompt, CallDirection, CallEndReason, CallHandler,
    CallHandlerChoice, CallModemState, CallRequest, CallRequester, CallResult, CallServiceStatus,
    CallSnapshot, CallState, CallTranscriptLine, CallTranscriptSpeaker, CallVoiceMode,
    CallVoiceStage, CallVoiceStageTiming, CallVoiceTiming, OpenCall, CALL_HISTORY_MAX_LIMIT,
};
pub use api::{
    CoverKernelAccessJobRequest, CoverKernelAccessProcessRequest, CoveredJob, CoveredJobSummary,
    CoveredProcess, CreateFolderSyncRequest, DurableKernelAccessIdentity, ExtendKernelSudoRequest,
    FileTransferConflict, FileTransferEndpoint, FileTransferJob, FileTransferRef,
    FileTransferState, FolderSyncMachineTarget, FolderSyncPeerSummary, FolderSyncState,
    FolderSyncSummary, ForgetGatewayKernelRequest, GatewayAttachmentRef, GatewayCommandResult,
    GatewayCommandStatus, GatewayFanOutEntry, GatewayFanOutFailure, GatewayFanOutOutcome,
    GatewayKernel, GatewayKernelStatus, GatewayKernelUpdate, GatewayKernelVia,
    GetFolderSyncStatusRequest, GetGatewayCommandStatusRequest, GetKernelAccessStatusRequest,
    GetVaultSecretStatusRequest, HeartbeatAttachmentsRequest, JoinKernelLinkRequest,
    KernelAccessCoveredKernel, KernelAccessGrant, KernelAccessHolderState, KernelAccessStatus,
    KernelAccessStatusReason, KernelDirectoryEntry, KernelFileFailure, KernelFileKind,
    KernelFileStat, KernelSet, KernelSudoTurn, KernelTarget, ListFolderSyncsRequest,
    ListGatewayKernelsRequest, ListKernelAccessGrantsRequest, ListKernelDirectoryRequest,
    ListOwnerInteractionsRequest, OnBehalfOf, OwnerInteraction, OwnerInteractionChoice,
    ReadKernelFileRequest, RemoveFolderSyncRequest, RenewKernelSudoRequesterRequest,
    RequestKernelAccessRequest, RequestKernelSudoRequest, RequestVaultSecretRequest,
    RestartKernelRequest, RestoreKernelTrashRequest, RevokeKernelAccessGrantRequest,
    SetFolderSyncPausedRequest, StartFileTransferRequest, StatKernelFileRequest,
    TrashKernelFilesRequest, TrashedKernelFile, VaultPaymentApproval, VaultPaymentClaim,
    VaultSecretStatus, WriteKernelFileRequest, ALL_KERNELS, KERNEL_FILE_MAX_CHUNK_BYTES,
    NOT_APPLICABLE_CODE,
};
pub use api::{
    DevicePin, LockCommand, LockNotificationKind, LockNotificationSummary, LockScreenCard,
    LockScreenCardKind, LockState,
};
pub use api::{
    DictationCommand, DictationContext, DictationKeyState, DictationModelState, DictationProvider,
    DictationRequest, DictationResult, DictationStatus, VoiceCapabilityProvider, VoiceCommand,
    VoiceContext, VoiceRequest, VoiceResult, DICTATION_MAX_AUDIO_BYTES, DICTATION_MAX_CHUNK_BYTES,
    DICTATION_SAMPLE_RATE_HZ,
};
pub use api::{
    GetKernelResourceTelemetryRequest, KernelResourceTelemetryDisk, KernelResourceTelemetryLogs,
    KernelResourceTelemetryMemory, KernelResourceTelemetryMetadata, KernelResourceTelemetryProcess,
    KernelResourceTelemetryRelease, KernelResourceTelemetrySnapshot,
    KERNEL_RESOURCE_TELEMETRY_SCHEMA,
};
pub use api::{
    HandoffOutcome, HandoffResponseAction, HandoffStatus, HandoffValue, InteractionOutcome,
    KernelAccessRequester, KernelAccessTerm, KernelConnectionClass, PasskeyPrompt,
    PasskeyPromptClosure, PasskeyPromptClosureReason, PasskeyPromptKind, SudoRequestPresentation,
};
pub use api::{
    KernelBrowserCommand, KernelBrowserDialogAction, KernelBrowserDisplayTarget,
    KernelBrowserInput, KernelBrowserMirrorAction, KernelBrowserOwnerScope, KernelBrowserRequest,
    KernelComputerCommand, KernelComputerInput, KernelComputerKeyState, KernelDesktopTarget,
};
pub use api::{
    MessagesAgentRef, MessagesCommand, MessagesRequest, MessagesResult, MessagesRules,
    MessagesStatus, SmsAutoReplyMode, SmsContactRule, SmsDeliveryState, SmsDirection,
    SmsMessageRecord, SmsRule, SmsSenderKind, SmsThreadSummary, MESSAGES_THREADS_LIMIT_DEFAULT,
    MESSAGES_THREADS_LIMIT_MAX, MESSAGES_THREAD_MESSAGES_LIMIT_DEFAULT,
    MESSAGES_THREAD_MESSAGES_LIMIT_MAX, SMS_MAX_BODY_CHARS, SMS_RULE_INSTRUCTION_MAX_CHARS,
};
pub use api::{NativeProviderServerRequest, NativeServerOperation, NativeServerResult};
pub use api::{
    NoteAnchor, NoteBox, NoteCommand, NoteResult, NoteSelection, NoteTextQuote, NoteWindow,
    NotesRequest,
};
pub use api::{
    VoiceCaptionSpeaker, VoiceConversationCommand, VoiceConversationEngine,
    VoiceConversationFeedEvent, VoiceConversationRequest, VoiceConversationResult,
    VoiceConversationState, VoiceConversationTarget, VoiceConversationView,
    VOICE_CONVERSATION_INPUT_RATE_HZ, VOICE_CONVERSATION_MAX_FRAME_BYTES,
    VOICE_CONVERSATION_RESOURCE,
};
pub use api::{
    WatcherCoalesce, WatcherDryRun, WatcherEvent, WatcherEventDeclaration, WatcherHealth,
    WatcherManifest, WatcherMode, WatcherRequest, WatcherScript, WatcherState, WatcherSummary,
};
pub use client::LocalDaemonClient;
pub use harness::{run_local_harness, LocalHarnessReport};

pub use api::{EnvironmentOperationRequest, GetEnvironmentOperationRequest};

pub use api::{
    AckEventsRequest, EventApprovalPointer, EventInteractionState, EventKernelHealth,
    EventKernelIssue, EventQuestion, EventQuestionChoice, EventQuestionTextReply, EventRefs,
    EventResolution, EventResolutionVia, EventRunState, EventSessionState, EventSourceFollow,
    EventSubscription, EventTarget, EventsBatch, GetEventSubscriptionRequest, ListEventsRequest,
    ListNotificationSourcesRequest, OutsideEvent, OutsideEventValue, SubscribeEventsRequest,
    UnsubscribeEventsRequest, WaitEventsRequest,
};

pub use api::{
    AccountLimitValues, AccountLimitsReading, AccountMachines, AccountSpend, LimitApproval,
    LimitApprovalKind, LimitScope, MachineLimitsReading, NoAskLimitsReading,
};

pub use api::{
    StoreAppDetail, StoreAppInstallStatus, StoreAppSummary, StorePublisherSummary, StoreRequest,
    StoreResponse,
};

pub use api::{
    ControlPlaneMachineTarget, ControlPlaneRequest, ControlPlaneResponse, MachineAcquisitionChoice,
    MachineAcquisitionEstimate, MachineAcquisitionOffer, MachineAcquisitionPeriod,
    MachineAcquisitionRequest, MachineAcquisitionRequestState, MachineAcquisitionRequestStatus,
    MachineAcquisitionResult, MachineAcquisitionTerms, MachineAllocationCapability, MachineOption,
};

pub use api::{
    AccountKernel, AccountKernelStatus, AccountKernelsRequest, ControlPlaneMachineRow,
    ControlPlaneSavedStateRow, MachineBilledCost, MachineEventReason,
};

pub use api::{
    CreateCredentialVaultRequest, CredentialVaultOrigin, IssueOwnMachineEnrollmentRequest,
    OwnMachineEnrollmentCommand,
};
