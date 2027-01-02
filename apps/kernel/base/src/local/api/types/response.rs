// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[rustfmt::skip]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum LocalDaemonResponse {
    AgentReleaseNotes { landing: u32, text: String },
    ComponentUpdates { entries: Vec<ComponentUpdateEntry> },
    AccountKernelsListed { kernels: Vec<AccountKernel> },
    AccountKernelUnlinked {
        target_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        removed_at: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        undo_until: Option<String>,
    },
    AccountKernelRemovalUndone { target_id: String },
    ControlPlane { result: ControlPlaneResponse },
    MachineAcquisition { result: MachineAcquisitionResult },
    Store { result: StoreResponse },
    SessionProcessesStopped { result: crate::runtime::process_resources::ProcessControlResult },
    SessionProcessStartedNow { process_id: String },
    RemoteJobPolicy { result: RemoteJobPolicy },
    SessionProcessRemoteStarted { session_id: String, process_id: String, job_id: String },
    ProviderUsageSnapshot { accounts: Vec<ProviderUsageAccount> },
    AgentUsageSnapshot { snapshot: AgentUsageSnapshot },
    UsageAlertUpdated { rule: Option<UsageAlertRule> },
    EventSubscription { subscription: EventSubscription },
    NotificationSources { sources: Vec<WorkflowNotificationSourceSummary> },
    EventsListed { events: Vec<OutsideEvent>, next_cursor: u64, oldest_cursor: u64, timed_out: bool },
    EventsAcknowledged { cursor: u64 },
    EventsCursorExpired { oldest_cursor: u64 },
    AgentDeadline { deadline: Option<AgentDeadline> },
    AgentTree { tree: AgentTree },
    OwnMachineEnrollment { enrollment: OwnMachineEnrollmentCommand },
    ProjectEnvironment { environment: ProjectEnvironmentView },
    ProjectEnvironmentSaved { environment: ProjectEnvironmentView },
    ProjectEnvironmentConflict { environment: ProjectEnvironmentView },
    EnvironmentOperation { operation: EnvironmentOperationView },
    SkillsV2 { result: crate::skill::v2::SkillsV2Response },
    WorkflowNotificationSourceRegistered { source: WorkflowNotificationSource },
    WorkflowNotificationAttached { subscription: WorkflowNotificationSubscription },
    WorkflowNotificationDetached { subscription_id: String },
    Watcher { watcher: WatcherSummary },
    /// `followers` are the caller's subscriptions to these watchers, on any kernel and in any Room.
    Watchers { watchers: Vec<WatcherSummary>, followers: Vec<WorkflowNotificationSubscription> },
    WatcherDryRun { result: WatcherDryRun },
    WatcherRemoved { watcher_id: String },
    WorkflowNotifications { sources: Vec<WorkflowNotificationSourceSummary>, subscriptions: Vec<WorkflowNotificationSubscription>, listeners: Vec<WorkflowNotificationSubscription>, diagnostics: Vec<WorkflowNotificationDiagnostic> },
    KernelSudoRequested { agent_id: String },
    /// Protocol 929: the secret prompt is up; `link` opens it on the owner's page.
    VaultSecretRequested { interaction_id: String, link: String, expires_at: u64, credential_id: String },
    VaultSecretStatusReported { interaction_id: String, credential_id: String, status: VaultSecretStatus },
    KernelSudoExtended { turn: KernelSudoTurn },
    KernelAccessGranted { grant: KernelAccessGrant, },
    /// Protocol 938: a `--no-wait` request's answer and `GetKernelAccessStatus`.
    KernelAccessStatus { status: KernelAccessStatus },
    /// Protocol 641: the grant now covers this process by name.
    KernelAccessCovered { grant_id: String, process: CoveredProcess, },
    /// Protocol 1041 (row 819): the grant or reach identity now covers this scheduled job.
    KernelAccessJobCovered { grant_id: String, job: CoveredJob, },
    KernelAccessGrantsListed {
        grants: Vec<KernelAccessGrant>,
        sudo_turns: Vec<KernelSudoTurn>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        durable_identities: Vec<DurableKernelAccessIdentity>,
    },
    OwnerInteractionsListed { interactions: Vec<OwnerInteraction> },
    KernelAccessRevoked { revoked: usize, },
    /// Protocol 569: whether the target still knows the requester (false: it ended there).
    KernelSudoRequesterRenewed { renewed: bool, },
    GatewayKernelsListed { kernels: Vec<GatewayKernel>, },
    /// A request sent to several kernels: one entry per kernel.
    GatewayFanOut { results: Vec<GatewayFanOutEntry>, },
    GatewayCommandStatus { command_id: String, status: GatewayCommandStatus, },
    /// Protocol 568: the attachments that no longer exist on this kernel.
    AttachmentsHeartbeated { lapsed: Vec<String>, },
    /// Protocol 568: the gateway paired with a self-hosted kernel.
    GatewayKernelJoined { kernel: GatewayKernel, },
    GatewayKernelForgotten { kernel_id: String, },
    /// A forwarded write succeeded and its complete reply exceeded the durable receipt limit.
    GatewayWriteCompleted {
        response_kind: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        session_id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
    },
    /// Protocol 568: the machine file requests.
    KernelFileStat { stat: KernelFileStat, },
    KernelDirectoryListed { path: String, entries: Vec<KernelDirectoryEntry>, truncated: bool, },
    KernelFileChunk { path: String, offset: u64, data_base64: String, size: u64, eof: bool, },
    /// Protocol 1012: what moved to the trash, and what could not (at least one item moved).
    KernelFilesTrashed { trashed: Vec<TrashedKernelFile>, failed: Vec<KernelFileFailure>, },
    /// Protocol 1012: what was put back (its original path), and what could not (at least one item came back).
    KernelTrashRestored { restored: Vec<String>, failed: Vec<KernelFileFailure>, },
    KernelFileWritten { path: String, received: u64, complete: bool, sha256: Option<String>, },
    FileTransfer { job: FileTransferJob, },
    FileTransfers { jobs: Vec<FileTransferJob>, },
    FolderSync { sync: FolderSyncSummary, },
    FolderSyncs { syncs: Vec<FolderSyncSummary>, },
    FolderSyncRemoved { sync_id: String, },
    RoomBrowserArtifact { result: crate::transport::runtime_tools::RuntimeToolResult },
    /// Protocol 477: the safe outcome of the owner's hand-off action.
    HandoffResolved { outcome: HandoffOutcome },
    /// MD-2: operation result; no CDP endpoints or profile paths.
    KernelBrowser { result: serde_json::Value, },
    /// Row 551: the hot reload was prepared; the kernel stops and its program starts again with the same PID.
    KernelRestarting { hot_reload: bool },
    /// Local 1085 (row 1900): the accounts with something on this kernel, their approvals and the latest join.
    AccountJoin { view: AccountJoinView },
    Notes { result: NoteResult, },
    Dictation { result: DictationResult, },
    Device { result: DeviceResult, },
    Call { result: CallResult, },
    Messages { result: MessagesResult, },
    Voice { result: VoiceResult, },
    VoiceConversation { result: VoiceConversationResult, },
    VisibleRegionCaptured { capture: VisibleRegionCapture },
    RoomTerminal { result: RoomTerminalResult },
    NativeProviderServer { result: NativeServerResult },
    AppPublisherEnrollmentStatus { operation: AppPublisherEnrollmentSummary, },
    AppInstallOperationStatus { operation: AppInstallOperationSummary, },
    AppPackageUploadStatus { upload: AppPackageUploadSummary, },
    AppInstallationsListed { installations: Vec<AppInstallationSummary>, next_cursor: Option<String>, /** Protocol 1086: which built-in Apps this machine could not add, why, and what to do; one sentence for the person and for agents. */ #[serde(default, skip_serializing_if = "Option::is_none")] builtin_apps_missing: Option<String>, },
    AppInstallation { installation: AppInstallationSummary, },
    AppInstallationJournal { installation_id: String, updates: Vec<AppUpdateSummary>, },
    AppDataSnapshotRestored { installation_id: String, generation: String, snapshot_id: String, },
    AppRequestFailed { code: AppRequestErrorCode, },
    AppDevPushBuilding { request_id: String },
    AppDevPushFailed { request_id: String, code: AppDevPushFailureCode, message: String },
    AppWorker { worker: AppWorkerSummary, },
    AppAutomations { installation_id: String, automations: Vec<AppAutomationSummary>, },
    AppAutomation { installation_id: String, automation: AppAutomationSummary, },
    ClientAppView(ClientAppViewResponse),
    UserAppViewOpened { view: UserAppView, frontend: AppFrontendBundle },
    UserAppViewsListed { views: Vec<UserAppView> },
    UserAppViewClosed { view_id: String },
    UserAppViewFrontend { view: UserAppView, frontend: AppFrontendBundle },
    UserAppViewCallResult { result: Option<serde_json::Value>, error: Option<AppViewChannelError> },
    UserAppViewsChanged { cursor: u64, views: Vec<UserAppView>, interactions: Vec<crate::session::RuntimeInteraction>, #[serde(default, skip_serializing_if = "Vec::is_empty")] handoffs: Vec<AppViewHandoffNotice> },
    AppViewPrepareReadyAck { handoff_id: String, remaining_views: u32, prepare_saves_closed: bool },
    AppViewOperation { receipt: Option<serde_json::Value> },
    UserDomainInteractionAnswered { interaction_id: String },
    /// `target_id` is the logical Room Tab ID, for subsequent inspection reads.
    AppViewInspected { installation_id: String, target_id: String, generation: String, development: bool, catalog_json: String },
    AppConfirmationInputChunk { interaction_id: String, offset: u64, total_bytes: u64, chunk: String, next_offset: Option<u64> },
    AppOAuthFlow(AppOAuthFlowSummary),
    /// The user's panel choice for the App's views in this session.
    AppViewPanelSet { installation_id: String, placement: Option<crate::session::AppPanelPlacement>, minimized: bool, },
    AppLogs { installation_id: String, entries: Vec<AppLogEntrySummary>, },
    AppInboxRoutes { installation_id: String, routes: Vec<AppInboxRouteSummary>, },
    AppConnections { installation_id: String, connections: Vec<AppConnectionSummary>, },
    AppAccounts { installation_id: String, credentials: Vec<AppCredentialSummary>, accounts: Vec<AppAccountSummary>, },
    AppAgentRules { installation_id: String, groups: Vec<AppAgentGroup>, exceptions: Vec<AppAgentException>, },
    AppAgentPermissions { installation_id: String, permissions: Vec<AppAgentPermissionSummary>, },
    /// Protocol 361: the caller's active installations and their configuration.
    AppSet { schema: String, installations: Vec<AppSetInstallation>, },
    /// Protocol 367: a publication's App plan (`chariox.publication-apps.v1`,
    /// each App with its signed `capabilities`), `null` when it uses no App;
    /// `pinned` once a deployment preparation pinned it.
    DeploymentAppsPreview { publication_id: String, pinned: bool, plan: Option<serde_json::Value>, #[serde(default, skip_serializing_if = "Option::is_none")] release_plan: Option<serde_json::Value>, },
    /// Protocol 367: the owner's consent to a deployment's Apps.
    DeploymentAppsConsent { consent: DeploymentAppsConsent, },
    AppFileGranted { operation_id: String, files: u32, },
    AppExternalFilesOpened { installation_id: String, operation_id: String, grant_ids: Vec<String>, },
    AppFileExport { operation_id: String, name: String, contents_base64: String, },
    /// Protocol 394: file requests ended (`requests`) and granted files the
    /// App had not imported (`files`).
    AppFileGrantsRevoked { installation_id: String, requests: u32, files: u32, },
    AppFolderGrantsListed { installation_id: String, grants: Vec<AppFolderGrantSummary>, pending_requests: Vec<AppFolderGrantRequestSummary>, },
    AppFolderGranted { installation_id: String, #[serde(default, skip_serializing_if = "Option::is_none")] operation_id: Option<String>, grant: AppFolderGrantSummary, },
    AppFolderRequestDeclined { installation_id: String, operation_id: String, },
    AppFolderGrantRevoked { installation_id: String, grant_id: String, },
    AppHostActionAccepted { operation_id: String, action: AppHostAction, },
    AppInboxOccurrenceAccepted { installation_id: String, route_id: String, occurrence_id: String, duplicate: bool, },
    SessionCreated { session: RuntimeSession, #[serde(default, skip_serializing_if = "Option::is_none")] agent: Option<AgentInstance>, #[serde(default, skip_serializing_if = "Option::is_none")] event_subscription_error: Option<EventKernelIssue>, },
    SessionAttached { attachment: RuntimeAttachment, },
    SessionViewAttached {
        attachment: RuntimeAttachment,
        state: Box<LocalDaemonResponse>,
        history: Box<LocalDaemonResponse>,
    },
    SessionDetached { attachment: RuntimeAttachment, },
    SessionMembersListed { members: Vec<SessionMember>, invites: Vec<SessionInvite>, },
    SessionInviteCreated {
        invite: SessionInviteRecord,
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    SessionInviteJoined {
        member: SessionMember,
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    SessionInviteRevoked {
        invite: SessionInvite,
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    WorkspaceLinkCreated {
        link: WorkspaceLinkDefinition,
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    WorkspaceLinksListed { links: Vec<WorkspaceLinkDefinition>, },
    WorkspaceLinkShown { link: WorkspaceLinkDefinition, },
    WorkspaceLinkAttached {
        link: WorkspaceLinkDefinition,
        attachment: WorkspaceLinkAttachment,
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    WorkspaceLinkDetached {
        link: WorkspaceLinkDefinition,
        detached: Vec<WorkspaceLinkAttachment>,
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    WorkspaceLiveSyncStatus { status: WorkspaceLiveSyncStatus, },
    WorkspaceLiveSyncModeUpdated {
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        effects: Vec<UserConfigMutationEffect>,
    },
    ProviderRunLaunched { provider_run: PublicProviderRun, },
    NativeProviderInteractionResolved { resolution: NativeProviderInteractionResolution, },
    ProviderRunLaunchAccepted { provider_run: PublicProviderRun, },
    ProviderRunsLaunchAccepted { provider_runs: Vec<ProviderRunBatchLaunchResult>, failures: Vec<BatchOperationFailure>, },
    ProjectsListed { projects: Vec<RuntimeProject>, },
    ProjectPinned { project: RuntimeProject, },
    ProjectCreated { project: RuntimeProject, },
    ProjectRenamed { project: RuntimeProject, },
    ProjectWorkspacesUpdated { project: RuntimeProject, },
    ProjectArchived {
        project: RuntimeProject,
        #[serde(with = "crate::session::mutation_wire::session_receipt_vec")]
        sessions: Vec<RuntimeSession>,
    },
    ProjectDeleted {
        project: RuntimeProject,
        #[serde(with = "crate::session::mutation_wire::session_receipt_vec")]
        sessions: Vec<RuntimeSession>,
    },
    ProjectRestored {
        project: RuntimeProject,
        #[serde(with = "crate::session::mutation_wire::session_receipt_vec")]
        sessions: Vec<RuntimeSession>,
    },
    ArchivedSessionsListed { sessions: Vec<ArchivedSessionSummary>, },
    SessionRestored {
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    SessionsListed { sessions: Vec<RuntimeSession>, },
    SessionResolved {
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    /// MP-08 / MP-09 / MP-10 / MP-11 A12: compact, home-owned control confirmation; local 1023 names it work.
    #[serde(rename = "AgentWorkUpdated")]
    AgentTaskUpdated {
        session_id: String,
        #[serde(rename = "work", with = "crate::durable_state::agent_lifecycle::work_one")]
        task: Box<crate::durable_state::agent_lifecycle::AgentTaskExecution>,
    },
    RoomWorkflowRunsControlled {
        results: Vec<RoomWorkflowRunControlResult>,
        inventory: crate::runtime::projection::RoomWorkflowInventory,
    },
    SessionState {
        room_workflows: crate::runtime::projection::RoomWorkflowInventory,
        session: RuntimeSession,
        /// Whether the caller this reply is for owns the Room, set for each caller by
        /// `redact_response_for_caller`. Clients offer the owner's views (Browser, Terminal, Files,
        /// Extensions) by this alone; they never compare user ids themselves.
        #[serde(default)]
        viewer_owns_room: bool,
        agent_activity: BTreeMap<String, crate::runtime::projection::AgentRuntimeActivity>,
        #[serde(default)]
        agent_activity_revision: u64,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        jobs: Vec<JobView>,
        /// Only processes owned by an agent visible in this Room.
        processes: Vec<crate::runtime::process_resources::SessionProcess>,
    },
    FinishedRoomWork {
        work: Vec<crate::durable_state::agent_lifecycle::AgentWork>,
        next_before: Option<i64>,
    },
    MachineRoomResources {
        processes: Vec<crate::runtime::process_resources::SessionProcess>,
        disk_usage: Vec<crate::runtime::disk_usage::DiskUsageEntry>,
    },
    RoomEnvironmentState { environment: crate::session::RoomEnvironmentSnapshot, },
    BrowserImportConsent { request_id: String, status: BrowserImportConsentStatus, },
    RoomEnvironmentSlice { binding: Option<RoomEnvironmentSliceBinding>, },
    RoomEnvironmentResourceInventory { inventory: RoomEnvironmentResourceInventory, },
    RoomEnvironmentTabAccessibility { accessibility: RoomEnvironmentTabAccessibility, },
    RoomEnvironmentScreenshotCaptured { artifact: RoomEnvironmentScreenshotArtifact, },
    RoomEnvironmentScreenshotChunk { chunk: RoomEnvironmentScreenshotChunk, },
    RoomEnvironmentEvents { replay: crate::session::EnvironmentReplay, },
    RoomEnvironmentActionHistoryListed { page: crate::session::EnvironmentActionHistoryPage, },
    RoomEnvironmentUpdated { environment: crate::session::RoomEnvironmentSnapshot, },
    RoomEnvironmentTakeoverUpdated { outcome: crate::session::TakeoverOutcome, environment: crate::session::RoomEnvironmentSnapshot, },
    RoomEnvironmentInputReleased { environment: crate::session::RoomEnvironmentSnapshot, },
    RoomEnvironmentActionSubmitted { action_id: String, environment: crate::session::RoomEnvironmentSnapshot, },
    RoomEnvironmentClipboardRead { content: RoomEnvironmentClipboardText, },
    RoomEnvironmentActionCancellationUpdated { outcome: crate::session::ActionCancellationOutcome, environment: crate::session::RoomEnvironmentSnapshot, },
    MetaagentTaskUpdated {
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        task: Option<crate::session::MetaagentTask>,
    },
    MetaagentEventsListed { events: Vec<serde_json::Value>, },
    MetaagentCommandsSearched { commands: Vec<serde_json::Value>, },
    MetaagentTurnOverview { overview: serde_json::Value, },
    MetaagentTurnBlob { blob: serde_json::Value, },
    MetaagentEventRead { event: serde_json::Value, },
    MetaagentEventsAcked { acked: Vec<serde_json::Value>, },
    TerminalCommandCatalog { catalog: TerminalCommandCatalog, },
    DaemonHealth { projection: DaemonHealthProjection, },
    KernelResourceTelemetry { snapshot: KernelResourceTelemetrySnapshot, },
    DebugBundleExported {
        bundle_dir: String,
        manifest_path: String,
        logs_path: String,
        log_root: String,
        record_count: usize,
        limit: usize,
    },
    ProviderRun { provider_run: PublicProviderRun, },
    ProviderRunSelectionUpdated { provider_run: PublicProviderRun, },
    ProviderCatalog { catalog: OpenCodeProviderCatalog, },
    ClientCatalogRevisions { revisions: ClientCatalogRevisions, },
    ClientCatalogSnapshot { snapshot: ClientCatalogSnapshot, },
    KernelResourcesWatched { refused: Vec<KernelResourceRefusal>, },
    UiSurfaceRegistered { surface_id: String, },
    UiStateUpdated { revision: u64, },
    UiActionAnswered { call_id: String, },
    UiSurfaceUnregistered { surface_id: String, },
    ProviderCommandCatalogs { catalogs: BTreeMap<String, ProviderCommandCatalog>, },
    McpServerInstalled { mcp: CharioxMcpServerConfig, path: PathBuf, },
    McpServerUpdated { mcp: CharioxMcpServerConfig, path: PathBuf, },
    McpServerUninstalled { name: String, path: PathBuf, },
    McpServersImported { outcome: McpImportOutcome, },
    ProviderCapabilitiesImported { report: ProviderCapabilityImportReport, },
    McpServer { mcp: CharioxMcpServerConfig, },
    McpServersListed { mcps: Vec<CharioxMcpServerConfig>, },
    EnvironmentRegistered { environment: CharioxEnvironmentConfig, path: PathBuf, },
    EnvironmentRemoved { name: String, path: PathBuf, },
    Environment { environment: CharioxEnvironmentConfig, },
    EnvironmentsListed { environments: Vec<CharioxEnvironmentConfig>, },
    ScriptValidated { script: CharioxScriptMetadata, },
    ScriptRegistered { script: CharioxScriptMetadata, path: PathBuf, },
    ScriptRemoved { script: CharioxScriptMetadata, path: PathBuf, },
    Script { script: CharioxScriptMetadata, },
    ScriptsListed { scripts: Vec<CharioxScriptMetadata>, },
    CredentialRegistered { credential: UserCredentialConfig, path: PathBuf, },
    CredentialUpserted { credential: UserCredentialConfig, path: PathBuf, },
    CredentialRemoved { credential: UserCredentialConfig, path: PathBuf, },
    Credential { credential: UserCredentialConfig, },
    CredentialsListed { credentials: Vec<UserCredentialConfig>, },
    ConnectorRegistered { connector: CharioxConnectorDefinition, path: PathBuf, },
    ConnectorUpserted { connector: CharioxConnectorDefinition, path: PathBuf, },
    ConnectorAdapterRegistered { adapter: CharioxConnectorAdapterDefinition, path: PathBuf, },
    ConnectorAdapterRemoved { adapter: CharioxConnectorAdapterDefinition, path: PathBuf, },
    ConnectorAdapter { adapter: CharioxConnectorAdapterDefinition, },
    ConnectorAdaptersListed { adapters: Vec<CharioxConnectorAdapterDefinition>, },
    ConnectorRemoved { connector: CharioxConnectorDefinition, path: PathBuf, },
    Connector { connector: CharioxConnectorDefinition, },
    ConnectorsListed { connectors: Vec<CharioxConnectorDefinition>, },
    ConnectorTested { execution: ConnectorExecution, },
    RelayStatus { status: RelayStatus, },
    RelayConfigured { status: RelayStatus, },
    MachineNameSet { status: RelayStatus, },
    CloudRelayStatus { profile: Option<CloudRelayProfile>, },
    CloudRelayLoginStarted { login: CloudRelayLoginStart, },
    CloudRelayLoginPolled { result: CloudRelayLoginPoll, },
    CloudRelayLoginApproved {
        user_code: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        machine_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        approved_by: Option<String>,
    },
    CloudRelayLoginApprovalsListed { approvals: Vec<CloudRelayLoginApproval>, },
    CloudRelayLoggedOut,
    CloudRelayConnected { status: RelayStatus, profile: CloudRelayProfile, },
    CloudRelayClientTokenIssued { profile: CloudRelayProfile, token: CloudRelayRuntimeToken, },
    KernelClientConnectionResolved { connection: KernelClientConnection, },
    UserConfig { path: PathBuf, config: CharioxUserConfig, },
    UserConfigSchema { entries: Vec<crate::config::UserConfigSchemaEntry>, },
    UserConfigUpdated {
        path: PathBuf,
        config: CharioxUserConfig,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        effects: Vec<UserConfigMutationEffect>,
    },
    OwnerVault { result: OwnerVaultResult },
    Assistants { result: AssistantsResult },
    CredentialSecretStored { key: String, },
    CredentialSecretDeleted { key: String, },
    CredentialVaultStatus {
        status: crate::secret::CharioxVaultUnlockStatus,
        unlock: crate::local::VaultUnlockOptions,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        copy_unlock_requests: Vec<crate::provider_account_copy::ProviderAccountCopyUnlockRequest>,
    },
    CredentialVaultLocked { status: crate::secret::CharioxVaultUnlockStatus, },
    CredentialVaultUnlocked { status: crate::secret::CharioxVaultUnlockStatus, action: String, },
    CredentialVaultKeySealed { seed: crate::secret::VaultKeySeed, },
    CredentialVaultUnlockAtStartUpdated { status: crate::secret::CharioxVaultUnlockStatus, },
    CredentialVaultManaged { status: crate::secret::CharioxVaultUnlockStatus, action: String, },
    ProviderAccountPortabilityPreflightPassed {},
    KernelRuntimeIdentityObserved { acknowledgement: KernelRuntimeIdentityObservationAcknowledgement, },
    ManagedContextTransferStarted { status: crate::managed_context::outbound_service::ManagedContextOutboundOperationStatus, },
    ManagedContextTransferStatus { status: crate::managed_context::outbound_service::ManagedContextOutboundOperationStatus, },
    ManagedContextLaunchTarget { target: ManagedContextLaunchTarget, },
    SlicesListed {
        slices: Vec<SliceRecord>,
        /// One entry for each slice this machine is starting.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        starts: Vec<crate::slice::SliceStartProgress>,
    },
    SliceCreated { slice: SliceRecord, },
    Slice { slice: SliceRecord, },
    SliceStarted { slice: SliceRecord, },
    SliceStopped { slice: SliceRecord, },
    SliceDeleted { slice: SliceRecord, },
    SliceProviderAuthImported { slice: SliceRecord, provider: String, status: String, },
    SliceProviderAuthRemoved { slice: SliceRecord, provider: String, status: String, },
    SliceProviderLoginStarted { slice: SliceRecord, login: SliceProviderLoginStart, },
    SliceDisplayEndpoint { endpoint: SliceDisplayEndpoint, },
    SliceLogs { slice: SliceRecord, entries: Vec<SliceLogEntry>, },
    SliceStateSaved { slice: SliceRecord, state: crate::slice::SliceSavedStateRecord, },
    SliceStateStatus { slice: SliceRecord, state: Option<crate::slice::SliceSavedStateRecord>, },
    SliceStateReset { slice: SliceRecord, removed_state: Option<crate::slice::SliceSavedStateRecord>, },
    SliceBackupCreated { slice: SliceRecord, backup: crate::slice::SliceBackupRecord, instructions: String, },
    SliceBackupRestored { slice: SliceRecord, backup: crate::slice::SliceBackupRecord, },
    /// `renewing`: the list is the last one while a renewal is still running (it follows as
    /// `remote_machines_changed`).
    RemoteMachinesListed { machines: Vec<RemoteMachineRecord>, offline_machines: Vec<OfflineMachineRecord>, #[serde(default, skip_serializing_if = "Option::is_none")] directory: Option<String>, #[serde(default, skip_serializing_if = "std::ops::Not::not")] renewing: bool, },
    RemoteMachineKernelsListed { machine_ref: String, kernels: Vec<RelayKernelPresence>, },
    /// A direct current relay registration observation. This does not prove
    /// historical heartbeat-ID absence or full MP-10 acceptance.
    FreshRemoteMachineKernelsObserved {
        machine_ref: String,
        query_started_at_ms: u64,
        query_completed_at_ms: u64,
        kernels: Vec<RelayKernelPresence>,
    },
    RoomListSessionsListed { page: RoomListSessionPage, },
    RoomListSnapshot { snapshot: RoomListSnapshot, },
    OwnerViewStatus {
        generation: String,
        tab_id: Option<String>,
        watchers: Vec<OwnerViewWatcher>,
        /// Local 1016 (additive): how many pictures the watching agents asked for; the owner tab answers the newest.
        #[serde(default)]
        snapshot_wanted: u64,
    },
    PaneFeed {
        feed: PaneFeed,
    },
    PersonInbox {
        cards: Vec<PersonInboxCard>,
        mutes: Vec<PersonInboxOrigin>,
        #[serde(default)]
        app_rules: Vec<AppNotificationRuleEntry>,
    },
    /// Local 1041 (row 1247): this kernel's answer to `ListInboxCards`. `machine` is what the
    /// owner calls this kernel; the entries keep the Inbox order (high priority, then newest).
    InboxCards {
        kernel_id: String,
        machine: String,
        entries: Vec<InboxCardEntry>,
        /// The agents whose notices arrive read on this kernel, so an agent can unmute them.
        mutes: Vec<PersonInboxOrigin>,
    },
    /// Local 1052: what a contacts command found or left.
    PersonContacts {
        contacts: PersonContactsResult,
    },
    /// The kernel's person document entries after the request's `after`, less the ones it brought, and
    /// the kernel's newest sequence: the caller's next `after`. Local 1031: `missing` lists, sorted, the
    /// sha256 of each file the kernel's document refers to that it does not hold; a client uploads those
    /// it has (`WritePersonAsset`).
    PersonDocSynced {
        entries: Vec<serde_json::Value>,
        sequence: u64,
        missing: Vec<String>,
    },
    /// Local 1042 (row 1439): machine-local owner UI continuity state snapshot.
    LocalUiStateSnapshot {
        revision: u64,
        state: Option<LocalUiStatePayload>,
    },
    /// Local 1042 (row 1439): new revision stored by `SaveLocalUiState`.
    LocalUiStateSaved {
        revision: u64,
    },
    /// Local 1031: `ReadPersonAsset`'s chunk; `size` is the whole file's and `eof` is set on its last chunk.
    PersonAssetChunk {
        sha256: String,
        offset: u64,
        data_base64: String,
        size: u64,
        eof: bool,
    },
    /// Local 1031: the bytes this kernel has of the upload; the next chunk starts at `received`.
    /// `complete` once the file is kept (its hash checked), also when it already was.
    PersonAssetWritten {
        sha256: String,
        received: u64,
        complete: bool,
    },
    NotificationSubscriptions {
        subscriptions: Vec<NotificationSubscriptionRow>,
        responsibilities: Vec<PersonResponsibilityRow>,
    },
    /// A dry run: what the source's latest occurrence would do. Nothing was sent.
    NotificationSubscriptionTested { result: String },
    NotificationTrace { subscription_id: String, lines: Vec<NotificationTraceLine> },
    ExternalProviderSessionsListed { page: ExternalProviderSessionPage, },
    ExternalProviderSessionsRefreshed { page: ExternalProviderSessionPage, },
    ExternalProviderSessionImported {
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
        agent: AgentInstance,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider_run: Option<PublicProviderRun>,
    },
    ExternalProviderAgentImported {
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
        agent: AgentInstance,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        provider_run: Option<PublicProviderRun>,
    },
    WorkspaceDirectoriesSearched { directories: Vec<String>, #[serde(default)] workspace_git: Vec<WorkspaceDirectoryGitSummary>, },
    WorkspaceDirectoryCreated { directory: String, },
    WorkspaceWorktreesListed { workspace_id: String, worktrees: Vec<WorkspaceWorktreeRecord>, workspace_empty: bool, },
    WorkspaceWorktreeCreated { workspace_id: String, worktree: WorkspaceWorktreeRecord, },
    WorkspaceWorktreeDeleted { workspace_id: String, worktree_id: String, path: String, },
    WorkspaceGitOverview { overview: WorkspaceGitOverview, },
    WorkspaceFilesListed { listing: WorkspaceRepoFileListing, },
    WorkspaceFileContent { content: WorkspaceFileContent, },
    WorkspaceFileContentNotModified {
        workspace_id: String,
        worktree_id: String,
        path: String,
        fingerprint: String,
        generated_at_ms: u64,
    },
    AgentUtilityCompleted { result: AgentUtilityResult, },
    WorkspaceCommitMessageGenerated { message: String, },
    WorkspaceGitActionCompleted { result: WorkspaceGitActionResult, },
    RemoteMachineApproved { machine: RemoteMachineRecord, },
    RemoteMachineForgotten { machine_id: String, display_name: String, },
    PairingInviteCreated { invite: PairingInviteRecord, },
    PairingInviteJoined { pairing: PairingJoinRecord, },
    TerminalPairingLinkCreated { pairing: TerminalPairingLinkRecord, },
    TerminalPairingLinkJoined {
        terminal: TerminalRecord,
        pairing: PairingJoinRecord,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        relay_token: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        kernel_pairing: bool,
    },
    TerminalsListed { terminals: Vec<TerminalRecord>, },
    PairedClientsListed { clients: Vec<PairedClientRecord>, },
    PairedClientRecorded { client: PairedClientRecord, },
    PairedClientRevoked { client: PairedClientRecord, },
    RelayIssuer { issuer: Option<RelayIssuerRecord>, },
    RelayClientTokenIssued { token: RelayClientToken, },
    ProviderAuthStatus { status: ProviderAuthStatus, },
    ProviderLoginStarted { login: ProviderLoginStart, },
    ProviderLoginStatus { login: ProviderLoginStatus, },
    ProviderLoginInputSent { login_id: String, byte_count: usize, },
    ProviderLoginVaultEntrySent { login_id: String, },
    ProviderLoginCancelled { login: ProviderLoginStatus, },
    ProviderLogoutStarted { logout: ProviderLoginStart, },
    ProviderLoggedOut {
        provider: String,
        account_profile: String,
        /// The login is shared with other machines, so only this machine's copy was removed.
        #[serde(default)]
        local_only: bool,
    },
    ProviderAccountProfilesListed {
        profiles: Vec<crate::account_profile::ProviderAccountProfile>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        copies: Vec<crate::provider_account_copy::ProviderAccountCopyProgress>,
    },
    ProviderAccountProfile { profile: crate::account_profile::ProviderAccountProfile, },
    ProviderAccountProfileRemoved { profile: crate::account_profile::ProviderAccountProfile, },
    ProviderAccountProfileDataDeleted { profile: crate::account_profile::ProviderAccountProfile, },
    ProviderAccountCopyOffers {
        offers: Vec<crate::provider_account_copy::ProviderAccountCopyOffer>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        unavailable_peers: Vec<crate::provider_account_copy::ProviderAccountCopyUnavailablePeer>,
    },
    ProviderAccountCopyWaiting { wait: crate::provider_account_copy::ProviderAccountCopyWait, },
    ProviderAccountCopied { receipt: crate::provider_account_copy::ProviderAccountCopyReceipt, },
    VaultEntryCopied { receipt: crate::vault_entry_copy::VaultEntryCopyReceipt, },
    ProviderAccountCredentialStored { provider: String, account_profile: String, credential_id: String, replaced: bool, },
    ProviderProcessesListed { processes: Vec<ProviderProcessInfo>, },
    ProviderProcessesTornDown { processes: Vec<ProviderProcessInfo>, },
    SessionUsage { report: crate::usage_accounting::report::SessionUsageReport },
    SessionHistoryOutline {
        agents: Vec<SessionHistoryOutlineAgent>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        notices: Vec<SessionHistoryPageEntry>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        remaining_agent_ids: Vec<String>,
    },
    SessionHistoryBlobContent { blob_id: String, entries: Vec<SessionHistoryPageEntry>, },
    SessionHistoryBlobContents { blobs: Vec<SessionHistoryBlobContentPage>, },
    AgentTranscriptPeek { peek: AgentTranscriptPeek, },
    AgentTranscriptEntryPage { page: AgentTranscriptEntryPage, },
    PromptInputHistory { entries: Vec<PromptInputHistoryEntry>, },
    PromptInputHistoryRecorded { entry: PromptInputHistoryEntry, },
    PromptSettingsListed { settings: Vec<crate::prompt_assembly::PromptSettingRecord>, },
    PromptSetting { setting: crate::prompt_assembly::PromptSettingRecord, },
    PromptSettingPreview { id: String, markdown: String, variables: BTreeMap<String, String>, },
    PromptSettingsReset { settings: Vec<crate::prompt_assembly::PromptSettingRecord>, },
    AgentVisitorAccessRead { refused: Option<String>, },
    AgentTriggerVisitorOpened { visitor: String, },
    AgentTriggerTranscript { page: AgentTriggerVisitorPage, },
    AgentTriggerInvoked { invocation: AgentTriggerInvocation, },
    AgentTriggerReplyRead { reply: AgentTriggerReply, },
    AgentTriggerHttpOptionsRead { enabled: bool, options: crate::session::AgentHttpOptions, },
    AgentTriggerCreated {
        trigger: crate::session::AgentTrigger,
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    AgentTriggerUpdated {
        trigger: crate::session::AgentTrigger,
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    AgentTriggerDeleted {
        trigger: crate::session::AgentTrigger,
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    TriggerDeliveryResent {
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    RecallEvents { events: Vec<HistoryEvent>, next_sequence: Option<u64>, },
    SemanticRecallEvents {
        results: Vec<SemanticRecallMatch>,
        next_cursor: Option<String>,
        unavailable_reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answer: Option<String>,
    },
    RuntimeNotices { notices: Vec<RuntimeNoticeRecord>, },
    RoomPinned {
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    KernelAccessDecisionResponded { interaction_id: String, },
    /// Protocol 1012: a small acknowledgement. The Room state follows on the event stream,
    /// never in this reply (a large Room made it exceed the gateway's reply limit).
    InteractionResponded { interaction_id: String, choice_id: String, outcome: InteractionOutcome, },
    DeploymentCredentialEnrollmentArmed {
        enrollment_id: String,
        profile_id: String,
        target_version: u64,
        session_id: String,
        agent_id: String,
        expires_at_ms: u64,
    },
    CredentialEnrollmentInteractionResolved {
        status: CredentialEnrollmentInteractionStatus,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        callback: Option<CredentialEnrollmentCallback>,
    },
    PromptSubmitted { session_id: String, outcome: PromptSubmissionOutcome<PromptReceipt>, },
    PromptsSubmitted {
        session_id: String,
        results: Vec<PromptBatchSubmissionResult>,
        failures: Vec<BatchOperationFailure>,
    },
    PromptCompleted { completion: PromptCompletion<PromptReceipt>, },
    PromptCancelled { cancellation: PromptCancellation<PromptReceipt>, },
    NothingToStop { session_id: String, agent_id: String, },
    /// Row 868: a Stop whose approved scope is no longer the agent's; nothing was cancelled.
    /// `active_prompt_id` names a turn that is running now.
    StopScopeChanged {
        session_id: String,
        agent_id: String,
        stop_ends: Vec<crate::runtime::projection::AgentStopTarget>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        active_prompt_id: Option<String>,
    },
    ActivePromptSteered {
        session_id: String,
        agent_id: String,
        active_prompt_id: String,
        steer_id: String,
        accepted_at_ms: u64,
    },
    QueuedPromptSteered { session_id: String, prompt: PromptReceipt, },
    QueuedPromptCancelled { session_id: String, prompt: PromptReceipt, },
    QueuedPromptUpdated { session_id: String, prompt: PromptReceipt, },
    SessionConfigUpdated {
        config: SessionConfigState,
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    AgentConfigUpdated {
        agent: AgentInstance,
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
        #[serde(default, skip_serializing_if = "SettingsApplies::is_now")]
        applies: SettingsApplies,
    },
    TerminalResized { session_id: String, cols: u16, rows: u16, },
    TerminalInputSent { session_id: String, attachment_id: String, byte_count: usize, },
    TerminalOutput { records: Vec<TerminalOutputRecord>, },
    RunCommand { result: RunCommandResult, },
    DirectoryTreeRead { result: ReadDirectoryTreeResult, },
    FileRead { result: ReadFileResult, },
    FileEdited { result: EditFileResult, },
    GitInspected { result: InspectGitResult, },
    ScreenshotCaptured { result: CaptureScreenshotResult, },
    FileTransferred { result: StoredTransferArtifact, },
    SessionEnded {
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    SessionDeleted {
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    KernelDeleted {
        kernel_id: String,
        #[serde(with = "crate::session::mutation_wire::session_receipt_vec")]
        deleted_sessions: Vec<RuntimeSession>,
    },
    SessionAliased {
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    SessionAliasSuggested { workspace_id: String, alias: String, },
    RoomSetupUpdated {
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    AgentAliased {
        agent: AgentInstance,
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    AgentSettings { agent: AgentSettings, },
    AgentProfileUpdated {
        agent: AgentInstance,
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
        #[serde(default, skip_serializing_if = "SettingsApplies::is_now")]
        applies: SettingsApplies,
    },
    AgentSpawned {
        agent: AgentInstance,
        #[serde(default, skip_serializing_if = "Option::is_none")] event_subscription_error: Option<EventKernelIssue>,
        /// When the agent's deadline ends its work; absent without one.
        #[serde(default, skip_serializing_if = "Option::is_none")] deadline_ms: Option<u64>,
        /// The branch checked out in the agent's folder; absent without one.
        #[serde(default, skip_serializing_if = "Option::is_none")] branch: Option<String>,
    },
    AgentsSpawned { agents: Vec<AgentInstance>, #[serde(default, skip_serializing_if = "Option::is_none")] event_subscription_error: Option<EventKernelIssue>, },
    TurnUndone { result: TurnUndoResult, },
    AgentForked {
        source_agent_id: String,
        agent: AgentInstance,
        provider_run: PublicProviderRun,
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
    },
    AgentMovedToRemote { agent: AgentInstance, },
    AgentMovedToLocal { agent: AgentInstance, },
    AgentMoveAborted { agent: AgentInstance, },
    RemoteExtensionManifestSynced { agent: AgentInstance, },
    HomeExtensionAuditListed { events: Vec<crate::durable_state::DurableStateEvent>, },
    SliceAuditListed { events: Vec<crate::durable_state::DurableStateEvent>, },
    AgentHidden {
        #[serde(with = "crate::session::mutation_wire::session_receipt")]
        session: RuntimeSession,
        agent: AgentInstance,
    },
    SubAgentsHidden {
        session_id: String,
        agent_id: String,
        hidden: bool,
        affected_agent_ids: Vec<String>,
    },
    AgentParentChanged { agent: AgentInstance },
    AgentDestroyed { agent: AgentInstance, },
    FinishedAgentsDeleted {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dry_run: bool,
        deleted: Vec<FinishedCleanupAgent>,
        kept: Vec<KeptCleanupAgent>,
    },
    AgentFocused { agent: AgentInstance, },
    AgentOutputSeenAcknowledged { session_id: String, agent_id: String, },
    AgentFocusCycled { agent: Option<AgentInstance>, },
    AgentExtensionGranted { agent: AgentInstance, },
    AgentExtensionRevoked { agent: AgentInstance, },
    AgentsListed { agents: Vec<AgentInstance>, },
    WorkflowCreated {
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    AgentWorkflowCreated {
        workflow: WorkflowDefinition,
        endpoint: crate::session::WorkflowEndpointDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowCodeValidated { result: crate::workflow_code::WorkflowCodeCompileResult, },
    WorkflowCodeApplied {
        result: crate::workflow_code::WorkflowCodeCompileAndApplyResult,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowCodeRun {
        result: crate::workflow_code::WorkflowCodeRunResult,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowRegistryListed { entries: Vec<crate::workflow_code::WorkflowRegistryEntryMetadata>, },
    WorkflowRegistryEntry { entry: crate::workflow_code::WorkflowRegistryEntryMetadata, },
    WorkflowRegistryEntryAdded { entry: crate::workflow_code::WorkflowRegistryEntryMetadata, },
    WorkflowRegistryEntryDeleted { name: String, path: PathBuf, },
    WorkflowRegistryEntryLoaded {
        entry: crate::workflow_code::WorkflowRegistryEntryMetadata,
        result: crate::workflow_code::WorkflowCodeCompileAndApplyResult,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowRegistryEntryRun {
        entry: crate::workflow_code::WorkflowRegistryEntryMetadata,
        result: crate::workflow_code::WorkflowCodeRunResult,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowCodeArtifactCreated { artifact: crate::workflow_code::WorkflowCodeArtifact, },
    WorkflowCodeArtifactUpdated { artifact: crate::workflow_code::WorkflowCodeArtifact, },
    WorkflowCodeSourceBound {
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowCodeRebuildPreview {
        preview: crate::workflow_code::WorkflowCodeRebuildPreview,
    },
    WorkflowCodeSourceRebuilt {
        preview: crate::workflow_code::WorkflowCodeRebuildPreview,
        result: crate::workflow_code::WorkflowCodeApplyReport,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowCodeSourceUpdatePreview {
        preview: crate::workflow_code::WorkflowCodeSourceUpdatePreview,
    },
    WorkflowCodeSourceUpdated {
        preview: crate::workflow_code::WorkflowCodeSourceUpdatePreview,
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowCodeArtifact { artifact: crate::workflow_code::WorkflowCodeArtifact, },
    WorkflowCodeArtifactsListed { artifacts: Vec<crate::workflow_code::WorkflowCodeArtifactMetadata>, },
    WorkflowCodeArtifactDeleted { name: String, path: PathBuf, },
    WorkflowCodeArtifactExported { package: crate::workflow_code::WorkflowCodeArtifactPackage, },
    WorkflowCodeArtifactImported { artifact: crate::workflow_code::WorkflowCodeArtifact, },
    WorkflowCodePackageExported { package: crate::workflow_code::WorkflowCodeArtifactPackage, },
    WorkflowCodePackageImported { artifact: crate::workflow_code::WorkflowCodeArtifact, },
    WorkflowCodeSourceExported { export: crate::workflow_code::WorkflowCodeSourceExport, },
    WorkflowAliased {
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowResponsibleSet {
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowRunAttentionCleared {
        run: WorkflowRun,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowsListed { workflows: Vec<WorkflowDefinition>, },
    WorkflowResolved { workflow: WorkflowDefinition, },
    WorkflowPublicationCreated {
        publication: WorkflowPublicationDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowPublicationsListed { publications: Vec<WorkflowPublicationDefinition>, },
    EventGeneratorCatalogPage { page: EventGeneratorCatalogPage, },
    EventGeneratorDetail { detail: EventGeneratorCatalogDetail, },
    EventGeneratorEventsPage { page: EventGeneratorEventPage, },
    EventGeneratorAuthorizationStarted { flow: EventGeneratorAuthorizationFlow, },
    EventGeneratorResourcesPage { page: EventGeneratorResourcePage, },
    EventConnectionsPage { page: EventConnectionPage, },
    EventConnection { connection: EventConnection, },
    EventConnectionAuthorizationStarted { authorization: EventConnectionAuthorization, },
    EventConnectionAuthorizationObserved {
        authorization: EventConnectionAuthorization,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        connection: Option<EventConnection>,
    },
    EventConnectionResourcesPage { page: EventGeneratorResourcePage, },
    EventConnectionTested { result: chariox_event_protocol::AegsConnectionTestEventResponse, },
    EventConnectionEvents { page: chariox_event_protocol::AegsReceivedEventPage, },
    EventConnectionEventReplayed { result: chariox_event_protocol::AegsReceivedEventReplayResponse, },
    EventConnectionDependencies { connection_id: String, dependencies: Vec<EventConnectionDependency>, },
    EventConnectionRemoved { connection: EventConnection, },
    EventDeliveryStatus { status: EventDeliveryStatus, },
    WorkflowPublication { publication: WorkflowPublicationDefinition, },
    WorkflowPublicationPackageExported {
        publication: WorkflowPublicationDefinition,
        package_version: u32,
        package_digest: String,
        package_archive_base64: String,
        package_files: Vec<WorkflowPublicationPackageFile>,
    },
    WorkflowPublicationDisabled {
        publication: WorkflowPublicationDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowPublicationRuntimeControlled {
        publication: WorkflowPublicationDefinition,
        action: WorkflowPublicationRuntimeAction,
        status: String,
        local_url: Option<String>,
        open_url: Option<String>,
        viewer_url: Option<String>,
        process_id: Option<u32>,
        message: Option<String>,
    },
    WorkflowPublicationDeploymentBound {
        publication: Box<WorkflowPublicationDefinition>,
        operation_key: String,
        deployment_id: String,
        release_id: String,
        package_digest: String,
        desired_revision: u64,
        state: String,
        runtime_session_id: Option<String>,
        local_url: Option<String>,
        tunnel_url: Option<String>,
        process_id: Option<u32>,
        replayed: bool,
    },
    WorkflowPublicationEndpointRegistered {
        publication: WorkflowPublicationDefinition,
        open_url: String,
        viewer_url: String,
        access: String,
        expires_at_ms: Option<u64>,
    },
    WorkflowPublicationMaterialized {
        publication_id: String,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
        agent_id_map: BTreeMap<String, String>,
    },
    WorkflowPublicationRuntimeActivated { publication_id: String, runtime_keys: Vec<String>, },
    WorkflowDesignOpAccepted {
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
        event: WorkflowDesignOpForwarded,
    },
    WorkflowDesignOpRejected {
        session_id: String,
        origin_client_id: String,
        op_id: String,
        message: String,
    },
    WorkflowEndpointCreated {
        endpoint: WorkflowEndpointDefinition,
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowEndpointAliased {
        endpoint: WorkflowEndpointDefinition,
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowEndpointBound {
        endpoint: WorkflowEndpointDefinition,
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowNodeAdded {
        node: WorkflowNodeDefinition,
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowNodeRemoved {
        node: WorkflowNodeDefinition,
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowNodeInstructionsUpdated {
        node: WorkflowNodeDefinition,
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowNodeCanCompleteRunUpdated {
        node: WorkflowNodeDefinition,
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowNodeCanEmitIntermediateOutputUpdated {
        node: WorkflowNodeDefinition,
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowNodeWaitForAllInputsUpdated {
        node: WorkflowNodeDefinition,
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowNodeIntermediateOutputSchemaUpdated {
        node: WorkflowNodeDefinition,
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowNodeMaxTurnsUpdated {
        node: WorkflowNodeDefinition,
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowEdgeAdded {
        edge: WorkflowEdgeDefinition,
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowEdgeRemoved {
        edge: WorkflowEdgeDefinition,
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowCanvasLayoutUpdated {
        layout: WorkflowCanvasLayout,
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowRunInvoked {
        workflow_run: WorkflowRun,
        workflow: WorkflowDefinition,
        endpoint: WorkflowEndpointDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowPromptEnqueued {
        queued_prompt: WorkflowQueuedPrompt,
        workflow: WorkflowDefinition,
        endpoint: WorkflowEndpointDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowGateEntries { entries:Vec<crate::durable_state::workflow_gate::Entry>, next_cursor:Option<String> },
    WorkflowGateModuleStored { sha256:String },
    WorkflowGateTested { report:chariox_app_runtime::workflow_gate::Report },
    WorkflowGateState { snapshot:crate::durable_state::workflow_gate::StateSnapshot },
    WorkflowEntryAccepted { entry:crate::durable_state::workflow_gate::Entry },
    WorkflowRunsListed {
        workflow_runs: Vec<WorkflowRun>,
        next_cursor: Option<String>,
    },
    WorkflowRun { workflow_run: WorkflowRun, },
    WorkflowRunCancelled {
        workflow_run: WorkflowRun,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowRunPaused {
        workflow_run: WorkflowRun,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowRunResumed {
        workflow_run: WorkflowRun,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowWatchdogCreated {
        watchdog: WorkflowWatchdogDefinition,
        workflow: WorkflowDefinition,
        endpoint: WorkflowEndpointDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowWatchdogsListed { watchdogs: Vec<WorkflowWatchdogDefinition>, },
    WorkflowWatchdogUpdated {
        watchdog: WorkflowWatchdogDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowWatchdogRemoved {
        watchdog: WorkflowWatchdogDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowScheduleCreated {
        schedule: WorkflowScheduleDefinition,
        workflow: WorkflowDefinition,
        endpoint: WorkflowEndpointDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowSchedulesListed { schedules: Vec<WorkflowScheduleDefinition>, },
    WorkflowScheduleUpdated {
        schedule: WorkflowScheduleDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowScheduleRemoved {
        schedule: WorkflowScheduleDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowSchedulePreviewed { preview: WorkflowSchedulePreview, },
    WorkflowFlushContextUpdated {
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowRunOutputSchemaUpdated {
        workflow: WorkflowDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowPromptQueuesListed { queues: Vec<WorkflowPromptQueueDefinition>, },
    WorkflowPromptQueueCreated {
        queue: WorkflowPromptQueueDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowPromptQueueUpdated {
        queue: WorkflowPromptQueueDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowPromptQueueRemoved {
        queue: WorkflowPromptQueueDefinition,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    QueuedWorkflowPromptsListed { queued_prompts: Vec<WorkflowQueuedPrompt>, },
    QueuedWorkflowPromptUpdated {
        queued_prompt: WorkflowQueuedPrompt,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    QueuedWorkflowPromptRemoved {
        queued_prompt: WorkflowQueuedPrompt,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowPromptQueueCleared {
        queued_prompts: Vec<WorkflowQueuedPrompt>,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
    WorkflowHandoffValidated { valid: bool, warning: Option<String>, },
    WorkflowTurnAcknowledged {
        workflow_run: WorkflowRun,
        #[serde(with = "crate::session::mutation_wire::workflow_session_receipt")]
        session: RuntimeSession,
    },
}

pub fn event_subscription_failure() -> EventKernelIssue {
    EventKernelIssue {
        code: "events_subscription_failed".into(),
        message: "Work was created, but automatic event subscription failed. Keep the returned IDs. Run chariox events subscription; if it ended, request a new access grant, otherwise remove unneeded targets or restore the connection, then subscribe using those IDs.".into(),
    }
}

impl LocalDaemonResponse {
    pub fn record_event_subscription_failure(&mut self) {
        let issue = match self {
            Self::SessionCreated {
                event_subscription_error,
                ..
            }
            | Self::AgentSpawned {
                event_subscription_error,
                ..
            }
            | Self::AgentsSpawned {
                event_subscription_error,
                ..
            } => event_subscription_error,
            _ => return,
        };
        *issue = Some(event_subscription_failure());
    }
}
