// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
export type { ClientStorage, ClientStorageKey, ClientStorageWrite } from "./platform/client-storage.js"
export { clientStorageChoiceKey } from "./platform/client-storage.js"
export { announcesMissedEvents, detachFromSession, isAttachmentGoneError, KernelRefusal, kernelResourcesSentinel, uiSurfaceSentinel, refusedByKernel, withheldByDeviceLock, type KernelResourceRefusal, type KernelResourceWatch } from "./platform/kernel-link.js"
export { KernelNeedsUpdate, requireWebKernelProtocol, webMinimumKernelProtocol } from "@chariox/kernel-transport/kernel-protocol-minimum"
export { retryDelayAfter, kernelLinkRetryDelaysMs, withRetryJitter } from "@chariox/kernel-transport/retry-delays"
export { DICTATION_MAX_AUDIO_BYTES, DICTATION_MAX_DURATION_SECONDS, dictationMessage, DictationRecorderError, type DictationPort, type DictationCapture, type DictationFailure, type DictationNotice, type DictationRecorder, type DictationRecorderEvents, type DictationRecording, type LiveDictationRecording } from "./platform/dictation.js"
export { OffloadSettingError, kernelSupportsOffloadDefaultPolicy, kernelSupportsOffloadLimits, offloadDefaultPolicyMinimumProtocolVersion, offloadDefaultPolicyPath, offloadDefaultPolicyShown, offloadLimitsMinimumProtocolVersion, offloadLimitsShown, type ConfirmedOffloadSetting, offloadWithoutAskingPath, offloadWithoutAskingResource, startKernelMachineAcquisition, type KernelMachineAcquisition, type OffloadChange, type OffloadSetting } from "./machine-acquisition/kernel-machine-acquisition.js"
export { browserH264MinimumProtocolVersion, browserH264Resource, kernelSupportsBrowserH264, startKernelBrowserH264, type KernelBrowserH264 } from "./browser-video/kernel-browser-h264.js"
export { kernelSupportsUsageLimitResume, startKernelUsageLimitResume, usageLimitResumeMinimumProtocolVersion, usageLimitResumePath, usageLimitResumeResource, type KernelUsageLimitResume, type UsageLimitResume } from "./usage-limit/kernel-usage-limit-resume.js"
export { assistantToolLoadingPath, assistantToolLoadingResource, defaultToolLoadingSettings, kernelCanReadToolLoading, roomAgentToolLoadingPath, roomAgentToolLoadingResource, startKernelToolLoading, type KernelToolLoading, type ToolLoadingMode, type ToolLoadingSettings, type ToolLoadingTarget } from "./tool-loading/kernel-tool-loading.js"
export { kernelRestartMinimumProtocolVersion, kernelSupportsKernelRestart, restartKernelRequest, updateThenRestartHint } from "./kernel-restart/kernel-restart.js"
export { isStripeUsageLimitCard, readUsageLimit, usageLimitAccountLabel, usageLimitAlternatives, usageLimitDecisionPrefix, usageLimitWording, type RoomUsageLimit, type UsageLimitAction } from "./room/usage-limit-stop.js"
export { dictationSetupKey } from "./dictation/setup-choice.js"
export * from "./phone/call-agent-prompt.js"
export * from "./phone/kernel-phone.js"
export type * from "./phone/phone-client.js"
export type * from "./contacts/kernel-contacts.js"
export * from "./messages/kernel-messages.js"
export type * from "./messages/messages-client.js"
export { startKernelDictation, DictationServiceError, type DictationServiceFailure, type DictationProvider, type DictationBetterModel, type DictationCalls, type DictationModelState, type DictationStatus, type KernelDictation } from "./dictation/kernel-dictation.js"
export type * from "./voice/index.js"
export type * from "./dictation/streaming-dictation.js"
export { insertDictatedWords } from "./prompt/dictation-insertion.js"
export type {
  KernelEventRecord,
  KernelEventSource,
  KernelId,
  KernelLink,
  KernelLinkStatus,
  KernelRequest,
  KernelSendOptions,
  RelayTokenIssuer,
} from "./platform/kernel-link.js"
export type {
  Collaboration,
  Collaborator,
  CollaborationLevel,
  RoomCollaborationInvite,
  RoomLinkInvite,
  PendingRoomInvite,
  AcceptedRoomInvite,
  ControlPlane,
  ControlPlaneKind,
  Entitlements,
  FirstPaintCache,
  HostedPrograms,
  Identity,
  KernelDirectory,
  KernelEntry,
  KernelPresence,
  PendingKernelRemoval,
  RelayAccess,
  RelayGrant,
  RelayGrantRequest,
} from "./control-plane/control-plane.js"
export type {
  AgentRef,
  ExplicitPromptTarget,
  PromptContext,
  PromptTarget,
  PromptWindow,
  RoomAgents,
  RoomRef,
  WorkflowNodeRef,
} from "./prompt-target.js"
export { promptTargetKernel, resolvePromptTarget } from "./prompt-target.js"
export type { AgentActivity, AgentStatus } from "./agent-status.js"
export { agentStatusOnKernel, agentStatusState, roomActivityState } from "./agent-status.js"
export { formatElapsed } from "./elapsed.js"
export * from "./clock-time.js"
export { createStore, type Store } from "./store.js"
export { acknowledgeAgentOutputSeenRequest } from "@chariox/kernel-transport/agent-output"
export * from "./inventory/session-activity.js"
export * from "./inventory/public-snapshot.js"
export * from "./navigator/kernels-store.js"
export * from "./navigator/machines-store.js"
export * from "./navigator/kernel-action.js"
export { kernelRetryPolicy, type KernelRetryPolicy } from "./navigator/kernel-retry-policy.js"
export * from "./navigator/outline.js"
export { kernelManagementGroups, kernelManagementStatus, kernelRemovable, kernelRemovalActivity } from "./navigator/kernel-management.js"
export * from "./navigator/responsible-choices.js"
export { applyLaunch, launchOf, type KernelLaunch, type LaunchDefaults, type LaunchState } from "./navigator/launch-store.js"
export { launchFreshMs, startNavigator, type AcknowledgeResult, type KernelChangeResult, type DirectoryPhase, type Navigator, type NavigatorDeps } from "./navigator/navigator.js"
export { boundedSend } from "./navigator/bounded-send.js"
export { inventoryReadGapMs } from "./navigator/kernel-inventory-store.js"
export { heldViewLink } from "./navigator/held-view-link.js"
export { linkFinished } from "./platform/shared-kernel-links.js"
export { type RoomChange } from "./requests/room-lifecycle.js"
export {
  applySnapshot as applyRoomsSnapshot,
  forgetKernelRooms,
  markRoomListFailed,
  noRooms,
  roomSummary,
  roomsOf,
  type KernelRooms,
  type ProjectSummary,
  type RoomListPhase,
  type RoomSummary,
  type RoomsState,
  type WorkflowSummary,
} from "./navigator/rooms-store.js"
export {
  agentsOfRoom,
  applySnapshot as applyAgentsSnapshot,
  forgetKernelAgents,
  noAgents,
  type AgentSummary,
  type AgentsState,
} from "./navigator/agents-store.js"

export * from "./room/agent-peek.js"
export * from "./room/app-offers.js"
export * from "@chariox/kernel-transport/session-history-requests"
export * from "./room/history.js"
export * from "./room/history-page-sequences.js"
export * from "./room/terminal-output-sequences.js"
export * from "@chariox/kernel-transport/room-terminal-stream"
export * from "./room/long-message.js"
export * from "./room/room-session.js"
export { RoomFileTooLarge } from "./room/room-file.js"
export { agentDisplayName } from "./room/room-state.js"
export { withRunningTurn } from "./room/goal-follow-up.js"
export { agentStatusLine, formatWaitAge, isInternalWaitId, isSubAgentWait, lastActivityText, liveActivityStep, livenessWithoutShownCards, livenessWithoutSubAgents, readLiveness, roomWaitKinds, runningStepWaitNote, TOOL_SILENT_AFTER_MS, waitReasonText, waitTaskDisplayName, type RoomLiveness, type RoomStopTarget, type RoomWaitEventReason, type RoomWaitKind, type RoomWaitingOn, type WaitReasonOptions } from "./room/wait-reason.js"
export type { RoomAgent, RoomWaitEvent, RoomAnswer, RoomDecision, RoomBanner, RoomGoalControl, RoomInteraction, RoomInteractionChoice, RoomInteractionReply, RoomBrowserRegion, RoomBrowserBinding, RoomSudoWindow, RoomSetupStep } from "./room/room-state.js"
export * from "./prompt/agent-move-choices.js"
export * from "./requests/agent-move.js"
export * from "./requests/stop-scope.js"
export * from "./prompt/prompt-service.js"
export { stopEndsOf, stopSettleMs, stopTurnOf, type StopEnds, type StopTurn, type StopTurns } from "./prompt/stop-turns.js"
export type { RoomSetup, RoomSetupProject, RoomWorktree, RoomWorktrees } from "./prompt/new-room.js"
export { customReplyProblem, decisionAsRequest, paneDecisions } from "./room/room-state.js"
export { answerLinkedRoomCard, followLinkedRoomCard, type LinkedRoomCard } from "./room/room-card-link.js"
export { BLOCKED_WORK_DECISION_PREFIX, isBlockedWorkDecision, isStoppedWork, requestAge } from "./room/request-words.js"
export { roomEnded } from "./room/room-ended.js"
export { PASSKEY_REQUIRED_TEXT, passkeyRefusal } from "./room/passkey-refusal.js"
export * from "./prompt/prompt-failure.js"
export { PreparedRoomCreationError } from "./launch/create-room.js"
export * from "./prompt/drafts.js"

export * from "@chariox/kernel-transport/agent-configuration"
export { kernelEntrySupportsServiceTier } from "./platform/service-tier.js"
export * from "./requests/agent-hide.js"
export * from "./agents/agent-instructions.js"
export * from "./requests/agent-parent.js"

export { hasLoadedProfileCatalog, profileChoices, providerModelChoices, serviceTierChoices } from "./prompt/profile-choices.js"
export type { ProfileField, ProfileChoice, ProfileSelection, ProviderModelChoice } from "./prompt/profile-choices.js"
export { readRoomCollaborators } from "./room/room-collaborators.js"
export type { RoomLinkRequest } from "./room/room-invite-link.js"

export * from "./provider-accounts/types.js"
export * from "@chariox/kernel-transport/provider-account-requests"
export type * from "./provider-accounts/enrollment.js"
export type * from "./provider-accounts/accounts.js"
export type * from "./provider-accounts/model.js"
export type * from "./provider-accounts/failure.js"
export type * from "./provider-accounts/registry.js"
export type * from "./provider-accounts/copy.js"
export * from "./provider-accounts/copy-wording.js"
export type * from "./provider-accounts/copy-model.js"
export type * from "./provider-accounts/vault-model.js"
export type * from "./provider-accounts/creation.js"
export type * from "./provider-accounts/login-session.js"
export * from "./prompt/note-attachment.js"
export type * from "@chariox/kernel-transport/room-environment-requests"
export * from "./room/remote-jobs.js"
export { rememberedWorkflowsOf, roomWorkflowsResource, type RoomWorkflowsSnapshot } from "./room/room-workflows.js"
export * from "./notification-center/person-inbox.js"
export type * from "./notification-center/notification-subscriptions.js"
export * from "./component-updates/component-updates.js"
export * from "./component-updates/component-update-rows.js"
export * from "./component-updates/component-updates-reader.js"
export type { RememberedEnvironment } from "./environment/remembered-environment.js"
export type * from "./room/environment-identity-store.js"
export type * from "./room/environment-store.js"
export * from "./room/screen-input-queue.js"
export * from "@chariox/kernel-transport/slice-requests"
export * from "./display/display-endpoint.js"
export * from "./requests/slice-response-validation.js"
export * from "./platform/prompt-notes.js"
export * from "@chariox/kernel-transport/workflow-requests"
export * from "./room/workflow-responsible.js"
export * from "./requests/agent-trigger-requests.js"
export * from "@chariox/kernel-transport/prompt-requests"
export { formatWorkflowConsolePayload } from "./room/workflow-console-payload.js"
export { extensionGrantKey, grantsForKind, hasExtensionGrant, readAgentExtensionGrants } from "./extensions/extension-grants.js"
export type { AgentExtensionGrant, ExtensionKind } from "@chariox/kernel-transport/extension-requests"
export { loadWorkflowCodeSource } from "./room/workflow-code-source.js"
export { workflowScheduleTriggerFromBuilder, parseOptionalPositiveInteger, type WorkflowScheduleBuilderMode, type WorkflowScheduleIntervalUnit } from "./room/workflow-schedule.js"
export { publicationOptions, defaultPublicationName, parsePublicationAdvanced, normalizePublicationName } from "./room/workflow-publication.js"
export { workflowSchedulesForSession } from "./room/workflow-schedules.js"
export { isLoopbackHost, publicationOpenUrl, publicationRuntimeError, publicationStatus, publicationViewerUrl, workflowPublicationRuntimeOutcome } from "./room/workflow-publication-access.js"
export type { WorkflowPublicationAccessSource, WorkflowPublicationRuntimeOutcome, WorkflowPublicationStatusTone } from "./room/workflow-publication-access.js"
export * from "./platform/kernel-response.js"
export { requestableAgentAlias, spawnAgentRequest } from "@chariox/kernel-transport/agent-spawn"
export { changeWorkflow } from "./room/workflow-lifecycle.js"
export * from "./usage-reference.js"
export * from "./usage-navigator.js"
export { onTurnEnd, type TurnEnd } from "./turn-end.js"

export * from "./usage-view.js"
// Loaded lazily by agent-usage-menu and settings-accounts so cold Room paint does not carry it.
export type { AccountTopAgentView, AccountUsageReadingView, AgentConsumptionView } from "./usage-consumption-view.js"
export { formatSentAt, formatTurnDuration } from "./transcript/turn-line.js"
export type { TurnLineItem } from "./transcript/turn-activity-summary.js"
export { mergeTerminalToolCallAndOutputSnapshots, parseToolSnapshotRecord, readNonEmptyString } from "./transcript/tool-call-records.js"
export type { ClipboardPort } from "./platform/clipboard.js"
export * from "@chariox/kernel-transport/extension-requests"
export * from "./extensions/extension-grants.js"
export * from "./extensions/extension-grant-confirmation.js"
export * from "./failure/plain-kernel-failure.js"
export * from "./failure/saving-stopped.js"
export * from "@chariox/kernel-transport/kernel-target-away"
export * from "./launch/provider-catalog.js"
export * from "./launch/account-options.js"
export * from "./launch/new-room-form.js"
export * from "./launch/launch-data.js"
export * from "./room/pending-room.js"
export * from "./passkeys/kernel-clock.js"
export * from "./passkeys/kernel-access-requester.js"
export * from "@chariox/kernel-transport/kernel-access-protocol"
export * from "./passkeys/kernel-access-grants.js"
export type * from "./passkeys/app-install.js"
export * from "./passkeys/passkey-prompts.js"
export type * from "./passkeys/passkey-prompt-context.js"
export type * from "./passkeys/passkey-prompt-registry.js"
export * from "@chariox/kernel-transport/interaction"

export { isCreationDraftId, newRoomDraftId, rememberCreationDraft, forgetCreationDraft, recoverCreationDrafts } from "./prompt/creation-drafts.js"

export { readTurnOutcome, turnOutcomeExplanation, turnOutcomeFailed, type TurnOutcome } from "./room/turn-outcome.js"

export type { RoomViewSnapshot } from "./room/room-session.js"
export type * from "./vault/entries.js"
export type { VaultUseError, VaultUseFields } from "./vault/use-binding.js"
export * from "./vault/unlock-duration.js"
export type * from "./vault/entries-model.js"
export type { PaymentCardInput, PaymentCardSummary } from "./vault/payment-card.js"
export * from "./vault/payment-approval.js"
export * from "./room/app-confirmation.js"

export { type NewVaultSecret, type VaultKindUse, type VaultActivity } from "./vault/owner-requests.js"

export type * from "./environment/project-environment.js"
export type * from "./environment/project-environment-requests.js"
export type * from "./environment/project-environment-model.js"
export type * from "./environment/project-environment-text.js"
export type * from "./environment/project-environment-sources.js"
export type * from "./environment/environment-launch.js"
export type * from "./environment/prepare-environment.js"
export type * from "./environment/launch-vault.js"
export * from "./notifications.js"
export type { KernelSources, KernelWatcherSources } from "./watcher-sources.js"
export { FileMissing } from "./files/api.js"
export type { ClipboardItem, CreateFolderSyncInput, FileConflict, FileEntry, FileFormat, FileInfo, OpenedFile, FileKind, FilesClipboard, FilesRegistryApi, FileTransfer, FileTransferState, FolderListing, FolderSync, FolderSyncPeer, FolderSyncState, KernelFiles, PasteClash, RestoreResult, TextPage, TransferProgress, TrashedFile, TrashResult } from "./files/api.js"
export type { FilesRegistry } from "./files/registry.js"
export type { ExternalChange, RecordAddress, ResourcePersistence, StoredRecord, StoredWrite } from "./platform/resource-persistence.js"
export { createDataStore, persistBatchMs, type DataStore, type DataStoreOptions, type PutOptions } from "./data/store.js"
export { createOptimisticResourceController, type OptimisticResourceActionOptions, type OptimisticResourceController } from "./data/optimistic-action.js"
export { defineResource, defineWindowResource, installationParams, neverLoaded, noParams, roomParams, type AnyResource, type ParamsCodec, type Resource, type ResourceDecoder, type ResourceDefinition, type ResourceScope, type ResourceView, type WindowResource } from "./data/resource.js"
export { contactsFeedResource, contactsListResource, decodeWindowResources, deviceAirplaneResource, deviceBluetoothResource, deviceDisplayResource, deviceMobileResource, deviceNotificationsResource, devicePowerResource, deviceSoundResource, deviceWifiResource, personSubscriptionsResource, phoneHistoryResource, storeAppDetailResource, storeCatalogResource, windowResources } from "./data/window-resources.js"
export { keepIdentity, mergeById, mergeValue } from "./data/merge.js"
export { appDisplayName, appLogoDataUrl, desktopAppsResource, entryHasView, filesExistenceResource, finishedRoomWorkResource, kernelsResource, kernelSourcesResource, kernelTerminalsResource, launchCatalogResource, machineRoomResources, pendingKernelRemovalsResource, readAppWindowMode, resources, roomAppsResource, roomListResource, roomViewBlockLimit, roomViewLimit, roomViewResource, slicesResource, sortDesktopApps, type AppLinkPattern, type AppWindowMode, type DesktopApp, type FinishedRoomWork, type RememberedKernelEntry, type RoomApp } from "./data/resources.js"
export { roomCollaboratorsResource, roomExtensionsResource, type RoomExtensions } from "./data/resources.js"
export { SYSTEM_APP_IDS, isSystemAppId, uninstallInstalledApp, type UninstallAppInput, type UninstallAppOutcome } from "./data/uninstall-app.js"
export type { KernelRequester, StoreAppDetail, StoreAppInstallStatus, StoreAppSummary, StoreCatalogListing, StoreInstallOperation, StorePublisherSummary } from "./app-store.js"
export type { AppDevActionDeclaration, AppDevInspectorProjection, AppDevInspectorWarning, AppDevModeState, AppDevPendingOperation, AppDevPushStatus, AppDevRecentEvent, AppDevRegistration, AppDevSourceRevision, AppDevToolDeclaration, AppInstallationRecord } from "./data/app-dev-mode-resource.js"
export type { AppFolderAccessMode, AppFolderGrant, AppFolderGrantRequest, AppFolderGrantsState, AppFolderGrantStatus } from "./data/app-folder-grants-resource.js"
export type { AppAgentPermission } from "./data/app-agent-permissions-resource.js"
export { feedKey, startKernelResourceFeed, type FeedParams, type FeedWatcher, type KernelResourceFeed } from "./data/kernel-feed.js"
export { machineNameSet, setMachineNameRequest } from "./machine-name/machine-name.js"
export { applyToMachines, type MachineApplyOutcome } from "./launch/apply-to-machines.js"
export { pickDefaultStoreKernel, readSelectedMachine, resolveSelectedMachine, retainSelectedMachineDefault, saveSelectedMachine, selectedMachineStoragePrefix } from "./launch/selected-machine.js"
export { newRoomPicksStoragePrefix, noRememberedPicks, readNewRoomPicks, rememberCreatedRoom, rememberPromptPicks, saveNewRoomPicks, type RememberedPicks } from "./launch/new-room-picks.js"

export { attachmentRetryPauses, holdRoomAttachment, type RoomAttachment, type RoomAttachmentOptions } from "./platform/room-attachment.js"
export * from "./requests/skills-v2-requests.js"
export * from "./skills/skills-references.js"
export * from "./skills/skills-catalog.js"
export * from "./skills/skills-service.js"
export { parseContextCompaction, type ContextCompaction } from "./context-compaction.js"

export { ownerViewResource, type OwnerViewWatcher, type OwnerViewStatus } from "./data/owner-view.js"
export { browserRestartMinimumProtocolVersion, browserRestartRequest, kernelSupportsBrowserRestart } from "./browser-restart/kernel-browser-restart.js"
export { browserSignedInSitesMinimumProtocolVersion, browserSignedInSitesRequest, browserSignOutSiteRequest, kernelSupportsBrowserSignedInSites, parseBrowserSignedInSitesReply, type BrowserSignedInSite, type BrowserSignedInSitesResult } from "./browser-restart/kernel-browser-sites.js"
export { kernelSpeaksRoomBrowserDownloads, roomBrowserDownloadsMinimumProtocol } from "@chariox/kernel-transport/room-browser-downloads"

export { RelayAccessEndedError } from "./control-plane/control-plane.js"

// TEMPORARY (Landing 18): the agents panel's client-side aggregator and search, until the kernel's own query (Landing 19).
export * from "./agents/person-agents.js"
export * from "./agents/agents-search.js"
export * from "./agents/agents-panel-state.js"
export * from "./agents/agents-panel-view.js"
export * from "./assistants/assistants.js"
export * from "./assistants/kernel-assistants.js"
// The assistant requests and the list filters load with the assistant actions and windows (their own subpaths), not with the
// first load: every file this barrel imports lands in it.
export type { AssistantChoices, AssistantsRequest, AssistantsResult } from "./requests/assistants.js"
export * from "./requests/assistants-support.js"
export { isAssistantsLoading, noAssistants, personAssistantRows, type AssistantsState } from "./navigator/assistants-store.js"
// Types only: the hub loads with the shell's UI surface chunk, which imports it from its own module.
export type * from "./ui-surface/ui-surface-hub.js"
export { personDocResource, type PersonDocRecord, type ResolvedPersonDoc } from "./person-doc/person-doc-resource.js"
// The person document's client (its copy, carrier and engine) is not exported here: the web loads it after the first render, from
// dist/person-doc/*.js, so the first load does not carry it.
export type { PersonDocValue, PersonDocWrite, PersonDocWriteContext } from "./person-doc/person-doc-copy.js"
export type { PersonDocDevice, PersonLayoutChange } from "./person-doc/person-doc-layout.js"
export { defaultDockPosition } from "./person-doc/person-dock-position.js"
// The window-only modules behind the window resources (data/window-resources.ts) are not re-exported at runtime: a module the barrel
// re-exports stays in the first-paint bundle. Windows import them through their own entry points (package.json `exports`).
export type * from "./device/kernel-device.js"
export { cameraStateOf, deviceAreasOf, deviceAreasResource, deviceLocationResource, deviceCameraResource } from "./device/device-feeds.js"
export {
  deviceLockFeedOf,
  deviceLockMinimumProtocolVersion,
  deviceLockPath,
  deviceLockRefusal,
  deviceLockRequest,
  deviceLockResource,
  deviceLockStateOf,
  kernelRefusesDeviceLock,
  kernelSupportsDeviceLock,
  kernelSupportsHeyPhoneWhileLocked,
  kernelTalksRemotelyWhileLocked,
  kernelTalksWhileLocked,
  parseDeviceLockState,
  startKernelDeviceLock,
  type DeviceLockCommand,
  type DeviceLockRefusal,
  type DeviceLockRequest,
  type DeviceLockSender,
  type DeviceLockState,
  type KernelDeviceLock,
  type LockNotificationKind,
  type LockNotificationSummary,
  type LockScreenCard,
  type LockScreenCardKind,
  type LockTalk,
  type LockTalkAgent,
} from "./device/kernel-lock.js"
