import { createCliAppActionsComposition } from "./cli-app-actions-composition.js"
import { createHydratedNoticeDeduplicator } from "./runtime-notice-filter.js"
import { createCliUserAppViewsComposition } from "./cli-user-app-views-composition.js"
import { sessionActivePromptForAgent } from "@chariox/kernel-client/session-prompt-identity"
import { performQueuedJobAction } from "./queued-job-actions.js"
import type { MutableLocalIpcClient } from "./mutable-local-ipc-client.js"
import { createCliViewPersistence } from "./cli-view-persistence.js"
import { recordPaneFirstFrame } from "./pane-first-frame-timing.js"
import { toggleFocusedTranscriptDetails } from "./transcript-details-controller.js"
import { createProviderLoginLinkOpener, localDesktopAvailable } from "./provider-login-link.js"
import { createProviderLoginInteractionController } from "./provider-login-interaction-controller.js"
import { getRelayStatus } from "./relay-api.js"
import { environmentSourceKernels } from "./environment-source-kernels.js"
import { clipboardCopyMessage, copyTextToClipboard } from "./clipboard.js"
import { openExternalUrl } from "./external-url.js"
import { installTerminalNativeSelection } from "./terminal-native-selection.js"
import { enableTerminalHyperlinks } from "./terminal-hyperlinks.js"
import { selectedProviderAccount } from "./waiting-room-provider-accounts.js"
import { createCliRoomWorkflowsComposition } from "./cli-room-workflows-composition.js"
import { createCliSubAgentsComposition } from "./cli-sub-agents-composition.js"
import { SubAgentsPane } from "./sub-agents-pane.js"
import { RoomWorkflowsPane } from "./room-workflows-pane.js"
import { createAppHostTerminal } from "./app-host-action.js"
import process from "node:process"
import { CloudClient } from "./cloud-client.js"
import { presentCloudSignedOut } from "./cloud-signed-out.js"
import { mergeRelayCloudProfile, saveRelayCloudProfile } from "./preferences.js"
import { AppDevLoop } from "./app-dev-loop.js"
import { isKernelOnThisMachine } from "./local-kernel-presence.js"
import { AppFileInstaller, formatInstallProgress } from "./app-install-file.js"
import { AppPublisherEnrollment } from "./app-publisher-file.js"
import { randomBytes } from "node:crypto"
import { homedir } from "node:os"
import { clearTimeout, setTimeout as startTimeout } from "node:timers"
import { setTimeout as sleep } from "node:timers/promises"

import { BoxRenderable, ScrollBoxRenderable, TextRenderable, type TextareaRenderable } from "@opentui/core"
import { useRenderer, useTerminalDimensions } from "@opentui/solid"
import { batch, createEffect, createSignal, on, onCleanup } from "solid-js"
import { reconcile } from "solid-js/store"

import type {
  BootstrapState,
  RuntimeProviderRun,
  RuntimeSession,
  TerminalOutputRecord,
  TranscriptEntry,
} from "./cli-types.js"
import { createCliAgentPaneComposition } from "./cli-agent-pane-composition.js"
import { createCliSecretInput } from "./cli-secret-input.js"
import { createCliAppState } from "./cli-app-state.js"
import { createCliAppCommandRoutingComposition } from "./cli-app-command-routing-composition.js"
import { createCliAppProcessRuntimeComposition } from "./cli-app-process-runtime-composition.js"
import {
  createCliAppWorkflowActionComposition,
  createCliAppWorkflowProjectionComposition,
} from "./cli-app-workflow-composition.js"
import { createCliOverlayInteractionComposition } from "./cli-overlay-interaction-composition.js"
import { createCliKernelApprovalComposition } from "./cli-kernel-approval-composition.js"
import { createCliPrimaryTranscriptComposition } from "./cli-primary-transcript-composition.js"
import { createCliPromptSurfaceComposition } from "./cli-prompt-surface-composition.js"
import { createCliResponseShellComposition } from "./cli-response-shell-composition.js"
import { createCliRuntimeProjectionComposition } from "./cli-runtime-projection-composition.js"
import { createCliSessionLifecycleComposition } from "./cli-session-lifecycle-composition.js"
import { createCliTranscriptRuntimeComposition } from "./cli-transcript-runtime-composition.js"
import { createCliWaitingRoomComposition } from "./cli-waiting-room-composition.js"
import { waitingRoomAllocationRemoteState } from "./waiting-room-machine-allocation.js"
import { createCliClosingStateController } from "./cli-closing-state-controller.js"
import {
  COMMAND_CENTER_OVERLAY_FOOTPRINT,
  RENDER_SCHEDULER_RENDERABLES_PER_FLUSH,
  RENDER_SCHEDULER_TREES_PER_FLUSH,
} from "./cli-runtime-tuning.js"
import { CliAppWorkspaceView } from "./cli-app-workspace-view.js"
import { createAgentFocusTransitionController } from "./agent-focus-transition-controller.js"
import {
  createCliRendererFocusController,
} from "./cli-renderer-focus-controller.js"
import { createCommandCenterLayoutController } from "./command-center-layout-controller.js"
import { createCommandCenterController } from "./command-center-controller.js"
import { renderCommandCenterOverlay } from "./command-center-renderer.js"
import { createWorkflowRegistrySuggestionController } from "./workflow-registry-suggestion-controller.js"
import { commandTreeFromTerminalCommandCatalog } from "./terminal-command-catalog.js"
import { createAgentPaneRuntimeResetController } from "./agent-pane-runtime-reset-controller.js"
import { createAgentPaneRuntimeStoreController } from "./agent-pane-runtime-store-controller.js"
import { createFooterFlashController } from "./footer-flash-controller.js"
import { createProviderAccountRecoveryController } from "./provider-account-recovery-controller.js"
import { providerAccountAdmissionBlocked, providerAccountsForProvider } from "./waiting-room-provider-accounts.js"
import { createHistoryLoadingRenderController } from "./history-loading-render-controller.js"
import { createHistoryScrollRestoreController } from "./history-scroll-restore-controller.js"
import { renderHistoryLoadingIndicator as renderHistoryLoadingIndicatorView } from "./history-loading-renderer.js"
import { createInteractionChoiceStoreController } from "./interaction-choice-store-controller.js"
import {
  DEBUG_LOGS_ENABLED,
  formatError,
  getLogger,
} from "./cli-runtime-singletons.js"
import {
  createCliUiBatchController,
} from "./cli-ui-batch-controller.js"
import { createPromptAttachmentIntakeController } from "./prompt-attachment-intake-controller.js"
import { createPromptSubmissionAgentStateController } from "./prompt-submission-agent-state-controller.js"
import {
  createPromptTextController,
} from "./prompt-text-controller.js"
import { createPromptStopController } from "./prompt-stop-controller.js"
import { createPrimaryTranscriptRuntimeStoreController } from "./primary-transcript-runtime-store-controller.js"
import {
  cancelActivePrompt,
} from "./prompt-runtime-api.js"
import {
  type QueuedPromptStripItem,
} from "@chariox/kernel-client/queued-prompt-strip-state"
import { createCliQueuedPromptController } from "./cli-queued-prompt-controller.js"
import {
  type BackendProviderId,
  normalizeBackendProviderId,
} from "./provider-catalog.js"
import {
  getProviderAccountProfile,
  getProviderCatalog,
  getProviderLoginStatus,
  getProviderRun,
  tryGetProviderRun,
} from "./provider-api.js"
import { createPromptInputRefController } from "./prompt-input-ref-controller.js"
import { createResponsePaneRenderRefStoreController } from "./response-pane-render-ref-store-controller.js"
import { createResponsePaneRenderScheduleController } from "./response-pane-render-schedule-controller.js"
import {
  extractPromptHistoryEntries,
} from "@chariox/kernel-client/prompt-history"
import { applyProviderRunProfileToSession } from "@chariox/kernel-client/prompt-provider-selection"
import {
  DEFAULT_CONNECTED_STATUS,
} from "./runtime.js"
import {
  type SessionChromeUpdateController,
} from "./session-chrome-update-controller.js"
import {
  SESSION_CONFIG_RESPONSE_LAYOUT_KEY,
} from "@chariox/kernel-client/session-config-projection"
import {
  sessionFocusedAgentId,
} from "@chariox/kernel-client/session-runtime-transition"
import { createSessionStateApplyController } from "./session-state-apply-controller.js"
import { resolveTerminalRecordAgentId as resolveTerminalRecordAgentIdFromState } from "./terminal-record-agent-resolver.js"
import { createTranscriptScrollboxRefController } from "./transcript-scrollbox-ref-controller.js"
import { createTranscriptRenderDeferralController } from "./transcript-render-deferral-controller.js"
import {
  type ToolTranscriptUpdate,
} from "./transcript.js"
import {
  decideBootstrapAction,
  formatSessionList,
  selectAttachableSession,
  type SessionListEntry,
} from "./sessions.js"
import {
  aliasSession,
  archiveSessionById,
  attachToSession,
  deleteSessionByRef,
  detachSessionAttachment,
  getSessionState,
  listSessions,
  resolveSession,
} from "./session-api.js"
import {
  catchUpAttachedSession,
  pollRuntimeNotices,
  pumpTerminalOutput,
  resizeSessionTerminal as maybeResize,
} from "./session-runtime-api.js"
import {
  createSplitPaneFooterRenderState,
} from "./split-pane-footer-renderer.js"
import {
  createStatusIndicatorRenderState,
} from "./status-indicator-renderer.js"
import { createRenderScheduler } from "./render-scheduler.js"
import { createTranscriptSyntaxStyle } from "./theme.js"
import {
  deriveWorkspaceShellContextForSession,
} from "./workspace-shell-controller.js"
import {
  getWorkspaceLiveSyncStatus,
} from "./workspace-link-api.js"
import {
  computeCurrentTranscriptTurnId as computeCurrentTurnId,
  computeNextTranscriptTurnId as computeNextTurnId,
} from "@chariox/kernel-client/transcript-entry-state"
import {
  type TranscriptEntryRenderable,
  type TranscriptSurfaceTone,
} from "./transcript-render.js"
import { createTranscriptSyntaxStyleController } from "./transcript-syntax-style-controller.js"
import { createTranscriptTurnStateController } from "./transcript-turn-state-controller.js"

export function CharioxCliApp(props: { bootstrap: BootstrapState }) {
  const [roomWorkflowWidth, setRoomWorkflowWidth] = createSignal(0)
  const {
    client, options, supportsKernelEventStream, initialBinding,
    initialSession, initialEntries, initialPromptDraft, initialWorkspaceTarget,
    initialWorktreeTarget, preferencesState, setPreferencesState, themeRevision,
    setThemeRevision, maxAgentsPerScreen, sessionState, setSessionState,
    attachmentState, setAttachmentState, providerRunState, setProviderRunState,
    createdSessionState, setCreatedSessionState, availableSessions, setAvailableSessions,
    waitingRoomProjects, setWaitingRoomProjects,
    providerCatalogState, setProviderCatalogState, providerCommandCatalogState, setProviderCommandCatalogState,
    terminalCommandCatalogState, setTerminalCommandCatalogState, themeRegistryState, relayStatusState,
    setRelayStatusState, remoteMachinesState, setRemoteMachinesState, remoteKernelsState,
    setRemoteKernelsState, providerAccountCopyOffersState, setProviderAccountCopyOffersState, providerAccountsState, setProviderAccountsState, slicesState, setSlicesState, terminalsState,
    setTerminalsState, externalProviderSessionsState, setExternalProviderSessionsState, externalProviderSessionsPageState,
    setExternalProviderSessionsPageState, waitingRoomInventoryStatus, setWaitingRoomInventoryStatus, waitingRoomHiddenKernelController,
    waitingRoomCloudNotice, setWaitingRoomCloudNotice, terminalPairingOpen, setTerminalPairingOpen,
    terminalPairingState, setTerminalPairingState, terminalPairingQrLines, setTerminalPairingQrLines,
    sessionBrowserOpen, setSessionBrowserOpen, managedMachineDialogOpen, setManagedMachineDialogOpen,
    agentLocationLabel, sessionBrowserIndex,
    setSessionBrowserIndex, startState, setWaitingRoomState, setWaitingRoomStateProjection,
    waitingRoomLaunchOwnershipRevision, pendingWorkspaceTarget,
    setPendingWorkspaceTarget, pendingWorktreeTarget, setPendingWorktreeTarget, multiAgentResponseLayout,
    setMultiAgentResponseLayout, entries, setEntries, activeStatusLabel,
    setActiveStatusLabel, providerActivityLabel, setProviderActivityLabel, agentActivityLabels,
    setAgentActivityLabels, streamingAgentId, setStreamingAgentId, statusLine,
    setStatusLine, fatalError, setFatalError, submitting,
    setSubmitting, entryCounter, setEntryCounter, daemonDisconnected,
    setDaemonDisconnected, kernelConnected, setKernelConnected, nextHistoryCursor,
    setNextHistoryCursor, agentPanePreviews, setAgentPanePreviews, agentPaneEntries,
    setAgentPaneEntries, agentBusyLatches, setAgentBusyLatches, sessionHydrating,
    setSessionHydrating, loadingHistory, setLoadingHistory, historyLoadingMessage,
    setHistoryLoadingMessage, workingAnimationFrame, setWorkingAnimationFrame, working,
    setWorking, footerFlash, setFooterFlash, pendingAttachments,
    setPendingAttachments, promptHistoryEntries, setPromptHistoryEntries, promptHistoryIndex,
    setPromptHistoryIndex, promptHistoryDraft, setPromptHistoryDraft, hotkeysOpen,
    setHotkeysOpen, collapsedTurnIdsByAgent, setCollapsedTurnIdsByAgent, workspaceScreenMode,
    setWorkspaceScreenMode, workspaceShellContext, setWorkspaceShellContext, workspaceShellEntries,
    setWorkspaceShellEntries, workspaceShellEntryCounter, setWorkspaceShellEntryCounter, workspaceLiveSyncStatus,
    setWorkspaceLiveSyncStatus, selectedWorkflowId, setSelectedWorkflowId, selectedWorkflowNodeId,
    setSelectedWorkflowNodeId, selectedWorkflowComponent, setSelectedWorkflowComponent, workflowInspectorMode,
    setWorkflowInspectorMode, workflowNodeInstructionsEditor, setWorkflowNodeInstructionsEditor,
  } = createCliAppState({
    bootstrap: props.bootstrap,
    cwd: process.cwd(),
  })
  const appLogger = getLogger("cli.app", {
    session_id: initialBinding?.session.id ?? null,
    attachment_id: initialBinding?.attachment.id ?? null,
    client_id: options.clientId,
  })
  const cloudClient = new CloudClient()
  onCleanup(() => cloudClient.stop())
  onCleanup(client.onRelaySubscriptionDiagnostic(diagnostic => {
    appLogger?.debug("relay subscription diagnostic", diagnostic)
  }))
  const renderer = useRenderer()
  onCleanup(installTerminalNativeSelection(renderer))
  void enableTerminalHyperlinks(renderer)
  const secretInput = createCliSecretInput(renderer)
  const providerLoginLink = createProviderLoginLinkOpener()
  onCleanup(secretInput.cancel)
  const dimensions = useTerminalDimensions()
  const setCenterMode = (_mode: "transcript") => {}
  const setDirectoryTreeState = (_value: null) => {}
  const promptInputRefController = createPromptInputRefController<TextareaRenderable>()
  const transcriptScrollboxRefController = createTranscriptScrollboxRefController<ScrollBoxRenderable>()
  const responsePaneRenderRefStore = createResponsePaneRenderRefStoreController<
    BoxRenderable, ScrollBoxRenderable,
    TextRenderable
  >()
  const splitPaneFooterRenderState = createSplitPaneFooterRenderState()
  const interactionChoiceStore = createInteractionChoiceStoreController()
  // RelayStatus identifies even an unconfigured local kernel. Read only its
  // public daemon ID; worker login IDs never enter the attached home's store.
  const providerLoginInteractions = createProviderLoginInteractionController({
    getKernelId: async () => relayStatusState()?.daemon_id ?? (await getRelayStatus(client)).daemon_id,
    getLoginStatus: (loginId) => getProviderLoginStatus(client, loginId),
    getAccountProfile: (provider, accountProfile) => getProviderAccountProfile(client, provider, accountProfile),
    accountLabel: (provider, accountProfile) => {
      // The plain label: the strip title and the Retry command must name the account, not its status.
      const profile = selectedProviderAccount(providerAccountsState(), provider, accountProfile)
      return profile?.label ?? accountProfile
    },
    localDesktop: localDesktopAvailable,
    openUrl: openExternalUrl,
    copyUrl: async (url) => clipboardCopyMessage(await copyTextToClipboard(url, renderer)),
    appendNotice: (message, tone) => appendNotice(message, tone),
    flashFooter: (message, tone) => flashFooter(message, tone),
    render: () => renderAgentInteractions(),
  })
  onCleanup(providerLoginInteractions.dispose)
  const agentPaneRuntimeStore = createAgentPaneRuntimeStoreController<
    ScrollBoxRenderable, TranscriptEntryRenderable, BoxRenderable,
    ToolTranscriptUpdate
  >()
  const statusIndicatorRenderState = createStatusIndicatorRenderState()
  const closingStateController = createCliClosingStateController()
  const primaryTranscriptRuntimeStore = createPrimaryTranscriptRuntimeStoreController<
    TranscriptEntryRenderable, BoxRenderable,
    ToolTranscriptUpdate
  >({
    initialMountedTranscriptAgentId: initialBinding
      ? sessionFocusedAgentId(initialSession)
      : null,
  })
  const transcriptSyntaxStyleController = createTranscriptSyntaxStyleController({
    createStyle: createTranscriptSyntaxStyle,
  })
  const historyScrollRestoreController = createHistoryScrollRestoreController({
    scheduleTimer: (callback, delayMs) => {
      startTimeout(callback, delayMs)
    },
    getScrollbox: transcriptScrollboxRefController.current,
    setLastScrollTop: primaryTranscriptRuntimeStore.setLastScrollTop,
  })
  let sessionChromeUpdateController: SessionChromeUpdateController
  const uiBatchController = createCliUiBatchController({
    batch,
    flushDeferredUpdates: () => {
      transcriptRenderDeferralController.flush()
      sessionChromeUpdateController.flushDeferred()
    },
  })
  const agentFocusTransitionController = createAgentFocusTransitionController()
  const transcriptTurnStateController = createTranscriptTurnStateController({
    initialCurrentTurnId: computeCurrentTurnId(initialEntries),
    initialNextTurnId: computeNextTurnId(initialEntries),
  })
  const promptSubmissionAgentStateController = createPromptSubmissionAgentStateController()
  const promptTextController = createPromptTextController({
    initialText: initialPromptDraft,
    getPromptInput: promptInputRefController.currentOrNull,
    refreshHighlights: () => refreshPromptAttachmentHighlights(),
  })
  const renderScheduler = createRenderScheduler({
    schedule: (callback) => startTimeout(callback, 0),
    clearSchedule: clearTimeout,
    maxTreesPerFlush: RENDER_SCHEDULER_TREES_PER_FLUSH,
    maxRenderablesPerFlush: RENDER_SCHEDULER_RENDERABLES_PER_FLUSH,
    requestRootRender: () => {
      ;(renderer as { requestRender?: () => void }).requestRender?.()
    },
  })
  const transcriptRenderDeferralController = createTranscriptRenderDeferralController({
    isBatched: uiBatchController.isBatched,
    getRenderable: transcriptScrollboxRefController.current,
    requestRender: (renderable) => {
      renderScheduler.requestRenderable(renderable)
    },
  })
  let syncQueuedPromptsForSession = (_session: RuntimeSession) => {}
  let handleQueuedPromptAction = (_entry: TranscriptEntry, _action: "steer" | "cancel") => {}
  let handleQueuedPromptStripAction = (_item: QueuedPromptStripItem, _action: "steer" | "cancel") => {}
  let queuedPromptStripItemsForAgentId = (_agentId: string | null | undefined): QueuedPromptStripItem[] => []
  let selectedQueuedPromptIndexForAgent = (_agentId: string | null | undefined): number => -1
  let handleQueuedPromptStripKey = (_event: {
    name?: string
    eventType?: string
    ctrl?: boolean
    meta?: boolean
    alt?: boolean
    shift?: boolean
    preventDefault?: () => void
    stopPropagation?: () => void
  }): boolean => false

  const {
    isAttached, focusedAgentId, multiAgentMode, workflowScreenShowing,
    splitAgentResponseMode, activeInteractionForAgent, focusedAgentInteraction, workflowPromptState,
    responsePaneSelection, responsePaneAgentSignature, responsePrimaryAgent, responseVisibleAgents,
    visibleTranscriptAgentId, responsePaneRows, primaryTranscriptSurfaceTone, auxiliaryTranscriptSurfaceTone,
    agentActivityLabel, focusedAgent, focusedBackendProvider, focusedProviderRun,
    resolveSessionAgent, agentBusyLatch, anyPromptWork, anyTurnWork,
    focusedQueueDepth, focusedActivePrompt, focusedActivityLabel, markAgentBusy,
    clearAgentBusy, focusedAgentBusy, allAgentsBusyState, setAgentActivityLabel,
    transcriptEntryProjectionController, visibleTranscriptEntries, connectedClientCount, activePrompt,
    focusedStatusBadge, runtimeDebugLogger, logProviderRunDebug, logViewDebug,
    logVisibleTranscriptOutput, logFocusedBadgeChange,
  } = createCliRuntimeProjectionComposition({
    appLogger,
    debugLogsEnabled: DEBUG_LOGS_ENABLED,
    attachmentState, sessionState, workspaceScreenMode, multiAgentResponseLayout,
    maxAgentsPerScreen,
    workflowScreenActive: () => workflowActions.workflowScreenActive(),
    selectedWorkflowId, selectedWorkflowNodeId, providerRunState, primaryTranscriptRuntimeStore,
    agentPaneRuntimeStore, agentPanePreviews, agentActivityLabels, setAgentActivityLabels,
    agentBusyLatches, setAgentBusyLatches, submitting, promptSubmissionAgentStateController,
    streamingAgentId,
    entries: () => entries,
    daemonDisconnected, transcriptScrollboxRefController,
  })
  createEffect(() => {
    if (!isAttached()) {
      return
    }
    const session = sessionState()
    // MP-08 / MP-09 / MP-10 / MP-11 G03: read outside the untracked signal updater.
    const attachmentId = attachmentState()?.id
    setWorkspaceShellContext((previous) =>
      deriveWorkspaceShellContextForSession(previous, session, attachmentId))
  })
  const historyLoadingRenderController = createHistoryLoadingRenderController({
    renderer,
    loading: loadingHistory,
    message: historyLoadingMessage,
    renderIndicator: renderHistoryLoadingIndicatorView,
  })
  const renderHistoryLoadingIndicator = historyLoadingRenderController.render
  const responsePaneRenderScheduleController = createResponsePaneRenderScheduleController({
    responseLayoutBox: responsePaneRenderRefStore.getLayoutBox,
    historyLoadingBox: historyLoadingRenderController.getBox,
    requestTree: (renderable) => renderScheduler.requestTree(renderable),
    requestRoot: () => renderScheduler.requestRoot(),
  })
  const scheduleResponsePaneRepaint = responsePaneRenderScheduleController.scheduleRepaint
  const {
    workflowInspector, bindWorkflowNodeInstructionsEditor,
  } = createCliAppWorkflowProjectionComposition({
    sessionState, selectedWorkflowId, selectedWorkflowNodeId, selectedWorkflowComponent,
    workflowInspectorMode, workflowNodeInstructionsEditor, agentPaneEntries, setSelectedWorkflowId,
    setSelectedWorkflowNodeId,
  })
  const promptStopController = createPromptStopController({
    getAttachment: attachmentState,
    getActivePrompt: () => sessionActivePromptForAgent(sessionState(), focusedAgentId() ?? sessionState().focused_agent_id ?? ""),
    getSessionId: () => sessionState().id,
    getFallbackStreamingAgentId: () => focusedAgentId() ?? streamingAgentId(),
    getCancellableTaskAgentId: () => {
      const agent = focusedAgentId() ?? sessionState().focused_agent_id
      return sessionState().agent_work?.some((task) => task.agent_id === agent
        && (!["done", "cancelled"].includes(task.state)
          || task.obligations.some((obligation) => obligation.status === "open"))) ? agent ?? null : null
    },
    onNothingToCancel: () => setStatusLine("Nothing to cancel: the focused agent is idle."),
    cancelActivePrompt: (sessionId, attachmentId, targetAgentId) => cancelActivePrompt(client, sessionId, attachmentId, targetAgentId),
    onCancellationRequested: (targetAgentId) => {
      appLogger?.info("requested active prompt cancellation")
      setStatusLine("Cancellation requested.")
      setStreamingAgentId(targetAgentId)
      setWorking(true)
      updateSessionChrome()
    },
    onCancellationFailed: (error) => {
      appLogger?.error("active prompt cancellation failed", {
        error: formatError(error),
      })
      setFatalError(formatError(error))
      updateSessionChrome()
    },
  })
  const resolveTerminalRecordAgentId = (record: TerminalOutputRecord) => {
    return resolveTerminalRecordAgentIdFromState({
      record,
    })
  }
  const rendererFocusController = createCliRendererFocusController(renderer)
  const describeRenderableDebug = rendererFocusController.describe
  const currentFocusedRenderable = rendererFocusController.current
  const {
    activateWaitingRoom, applyAccountSelection, applyModelSelection, applyModeSelection, applyPermissionSelection,
    applyProviderCatalogChanged, applyProviderSelection,
    applyRelayStatusChanged, applyRemoteMachinesChanged, applySlicesChanged, applyVariantSelection,
    applyWaitingRoomTransportClosed, applyWaitingRoomRowsChanged, applyWaitingRoomSessionLifecycleAction, connectDetachedKernelFromWaitingRoom, currentModelId,
    restoreWaitingRoomProject, renameWaitingRoomProject,
    currentProviderSelection, currentVariantId, promptMetaParts, promptUsageMeta,
    reconcileWaitingRoom, reconcileWaitingRoomProjection: reconcileLaunchState, refreshWaitingRoomData,
    loadWaitingRoomSessionHistory, refreshWaitingRoomDataNow, startSessionFromWaitingRoomDefaults,
    waitingRoomTargets, editWaitingRoomWorkspace,
  } = createCliWaitingRoomComposition({
    onLaunchRefused: (message, retry) => providerAccountRecovery.showLaunchRefusal(message, retry),
    client, cloudClient, options, appLogger, formatError,
    isAttached, kernelConnected, startState, setWaitingRoomState, setWaitingRoomStateProjection,
    waitingRoomLaunchOwnershipRevision,
    availableSessions, setAvailableSessions, waitingRoomProjects, setWaitingRoomProjects,
    providerCatalogState, setProviderCatalogState,
    providerCommandCatalogState, setProviderCommandCatalogState, themeRegistryState, waitingRoomCloudNotice,
    waitingRoomInventoryStatus, setWaitingRoomInventoryStatus, waitingRoomHiddenKernelController, relayStatusState,
    setRelayStatusState, remoteMachinesState, setRemoteMachinesState, remoteKernelsState,
    setRemoteKernelsState, setProviderAccountCopyOffersState, providerAccountsState, setProviderAccountsState, terminalsState, setTerminalsState, externalProviderSessionsState,
    setExternalProviderSessionsState, externalProviderSessionsPageState, setExternalProviderSessionsPageState, slicesState,
    setSlicesState, pendingWorkspaceTarget, setPendingWorkspaceTarget, pendingWorktreeTarget, setPendingWorktreeTarget, preferencesState,
    setPreferencesState, setThemeRevision,
    resetTranscriptSyntax: () => {
      transcriptSyntaxStyleController.reset()
    },
    applyResponseLayout: () => applyResponseLayout(),
    renderCommandCenter: () => renderCommandCenter(),
    rebuildTranscript: () => rebuildTranscript(),
    updateSessionChrome: () => updateSessionChrome(),
    syncCommandCenter: (text?: string) => syncCommandCenter(text),
    handleCloudCommand: (command) => handleCloudCommand(command),
    setPromptText: (text) => setPromptText(text),
    focusPrompt: () => {
      promptInputRefController.focus()
    },
    openTerminalPairingDialog: () => openTerminalPairingDialog(),
    openSessionBrowserDialog: () => openSessionBrowserDialog(),
    closeSessionBrowserDialog: () => closeSessionBrowserDialog(),
    attachBinding: (session, createdSession, launch) => attachBinding(session, createdSession, launch),
    rollbackAttachedSession: (sessionId) => rollbackAttachedSession(sessionId),
    flashFooter: (message, tone, display) => flashFooter(message, tone, display),
    setKernelConnected, setDaemonDisconnected, sessionBrowserOpen, focusedProviderRun,
    focusedAgent, focusedAgentId, providerRunState, sessionState,
    applySessionState: (session) => applySessionState(session),
    setProviderRunState,
    appendNotice: (text) => appendNotice(text),
  })
  const commandCenterLayoutController = createCommandCenterLayoutController({
    terminalHeight: () => dimensions().height,
    promptHeight: () => promptInputRefController.height(1),
  })
  const commandCenterVisibleRowCount = commandCenterLayoutController.visibleRowCount
  const workflowRegistrySuggestions = createWorkflowRegistrySuggestionController({
    client, sessionState, formatError,
  })
  const commandCenterController = createCommandCenterController<BoxRenderable>({
    getCommandTree: () => commandTreeFromTerminalCommandCatalog(terminalCommandCatalogState(), {
      surface: isAttached() ? "session" : "room_list",
      executionTargets: isAttached()
        ? ["kernel", "terminal_local", "prompt_prefix"]
        : ["kernel", "terminal_local"],
    }),
    getProviderCatalog: providerCatalogState,
    getProviderCommandCatalogs: providerCommandCatalogState,
    getCurrentProvider: () => normalizeBackendProviderId(currentProviderSelection().provider),
    getProviderAccountCopyOffers: providerAccountCopyOffersState,
    getProviderAccounts: () => providerAccountsState() ?? [],
    getCurrentAccount: () => currentProviderSelection().accountProfile,
    getFocusedProvider: focusedBackendProvider,
    getCurrentModel: currentModelId,
    getCurrentVariant: currentVariantId,
    getAgentAliases: () => isAttached()
      ? sessionState().agents.flatMap((agent) => agent.alias?.trim() ? [agent.alias.trim()] : [])
      : [],
    getWorkflowRegistryEntries: workflowRegistrySuggestions.entries,
    refreshWorkflowRegistryEntries: workflowRegistrySuggestions.refresh,
    getPromptText: promptTextController.currentText,
    replacePromptText: promptTextController.setText,
    executeCommand: async (command) => {
      await executeCommandCenterCommand(command)
      if (workflowRegistrySuggestions.shouldInvalidate(command)) {
        workflowRegistrySuggestions.invalidate()
      }
    },
    onCommandError: (error) => {
      flashFooter(formatError(error), "error")
    },
    render: (state, box) => {
      renderCommandCenterOverlay({
        box,
        renderer,
        open: state.open,
        items: state.items,
        selectedIndex: state.selectedIndex,
        visibleRowCount: commandCenterVisibleRowCount(),
        promptHeight: promptInputRefController.height(1),
        overlayFootprint: COMMAND_CENTER_OVERLAY_FOOTPRINT,
      })
    },
  })
  const syncCommandCenter = commandCenterController.sync
  const commandCenterOpen = commandCenterController.open
  const clearCommandCenter = commandCenterController.clear
  const handleCommandCenterKey = commandCenterController.handleKey
  const selectCommandCenterFromSubmit = commandCenterController.selectFromSubmit
  const renderCommandCenter = commandCenterController.render
  workflowRegistrySuggestions.setResync(() => {
    if (commandCenterOpen() && workflowRegistrySuggestions.shouldRefresh(promptTextController.currentText())) {
      syncCommandCenter(promptTextController.currentText())
    }
  })
  const {
    addPendingPromptAttachments, appendPromptEchoToSharedHistory, beginSubmittedPromptUi, clearPendingPromptAttachments,
    clearPendingPromptDraftPersist, flushPendingPromptDraftPersist, footerHint, handlePromptContentChange,
    navigatePromptHistoryInput, persistablePromptDraft, persistSessionPromptState, promptAreaBackground,
    promptInputHistoryRefreshController, promptInputMaxHeight, promptPlaceholder,
    recordPromptAreaHistoryEntry, refreshPromptAttachmentHighlights, removeLastPendingPromptAttachment, removePromptAttachmentsForEdit,
    restoreFailedPromptUi, retainPromptFocus, scheduleSharedPromptInputHistoryRefresh, sessionStatusMode,
    setPromptText, syncPromptPlaceholder, syncPromptTextSnapshot,
  } = createCliPromptSurfaceComposition({
    client, appLogger, formatError,
    scheduleTimer: startTimeout,
    clearTimer: clearTimeout,
    daemonDisconnected, working, anyPromptWork, anyTurnWork,
    submitting, focusedQueueDepth, fatalError, focusedActivePrompt,
    statusLine, isAttached, workflowScreenShowing, workflowPromptState, focusedAgentId,
    themeRevision, preferencesState, setPreferencesState, setPromptHistoryEntries,
    setPromptHistoryIndex, setPromptHistoryDraft, promptTextController, attachmentState,
    promptHistoryEntries, promptHistoryIndex, promptHistoryDraft, promptInputRefController,
    pendingAttachments, setPendingAttachments,
    terminalHeight: () => dimensions().height,
    requestRender: () => (renderer as { requestRender?: () => void }).requestRender?.(),
    updateSessionChrome: () => updateSessionChrome(),
    syncCommandCenter, clearCommandCenter,
    attachPromptFiles: (files, insertAt) => attachPromptFiles(files, insertAt),
    getCwd: () => process.cwd(),
    flashFooter: (message, tone, display) => flashFooter(message, tone, display),
  })
  const subAgents = createCliSubAgentsComposition({ client, session: sessionState, attached: isAttached, attachmentId: () => attachmentState()?.id ?? null, focusedAgentId, width: () => dimensions().width, failed: error => appLogger?.error("sub_agents_cancel_failed", { error: formatError(error) }) })
  const {
    assignDialogOverlayBox, closeActiveDialogOverlay, closeHotkeys, closeSessionBrowserDialog,
    closeTerminalPairingDialog, captureCopyKey, capturePaste, replayCopyKey, discardCopyInput, copyPromptSelection, dialogOverlayOpen, handleHotkeysToggleShortcut,
    handleManagedMachineDialogKey, handlePromptSelectionSurfaceMouseUp, handleSessionBrowserKey,
    openProjectEnvironment, handleProjectEnvironmentKey, openSessionProcesses, handleSessionProcessesKey, confirmProcessStop,
    openHotkeys, openManagedMachineDialog, openSessionBrowserDialog,
    openTerminalPairingDialog, renderHotkeysOverlay,
  } = createCliOverlayInteractionComposition({
    client, renderer, dimensions, appLogger,
    environmentSourceKernels: () => environmentSourceKernels(cloudClient, async () => relayStatusState()?.daemon_id ?? (await getRelayStatus(client)).daemon_id),
    formatError,
    debugLogsEnabled: DEBUG_LOGS_ENABLED,
    loadSessions: loadWaitingRoomSessionHistory,
    sessionState, isAttached, availableSessions, waitingRoomProjects, sessionBrowserIndex, setSessionBrowserIndex,
    currentFocusedRenderable, promptInputRefController, describeRenderableDebug,
    scheduleTimer: startTimeout,
    hotkeysOpen, setHotkeysOpen, terminalPairingOpen, setTerminalPairingOpen,
    subAgentsOpen: subAgents.cardOpen, closeSubAgents: subAgents.closeCard, subAgentsRows: subAgents.cardRows,
    terminalPairingState, setTerminalPairingState, terminalPairingQrLines, setTerminalPairingQrLines,
    sessionBrowserOpen, setSessionBrowserOpen, managedMachineDialogOpen, setManagedMachineDialogOpen,
    startState, reconcileWaitingRoom, providerCatalogState, themeRegistryState,
    waitingRoomRemoteState: () => {
      const targets = waitingRoomTargets()
      return {
        ...targets,
        ...waitingRoomAllocationRemoteState(targets.machineAllocationCapability),
        relay: relayStatusState(),
        machines: remoteMachinesState(),
        kernels: remoteKernelsState(),
        providerAccounts: providerAccountsState(),
        terminals: terminalsState(),
        slices: slicesState(),
        projects: waitingRoomProjects(),
      }
    },
    options,
    flashFooter: (message, tone, display) => flashFooter(message, tone, display),
    attachBinding: (session, createNew, launch) => attachBinding(session, createNew, launch),
    applyWaitingRoomSessionLifecycleAction,
  })
  const captureSelectionKey = (event: import("@opentui/core").KeyEvent) => captureCopyKey(event)
  const captureSelectionPaste = () => capturePaste()
  renderer.keyInput.prependListener("keypress", captureSelectionKey)
  renderer.keyInput.prependListener("keyrelease", captureSelectionKey)
  renderer.keyInput.prependListener("paste", captureSelectionPaste)
  onCleanup(() => {
    renderer.keyInput.off("keypress", captureSelectionKey)
    renderer.keyInput.off("keyrelease", captureSelectionKey)
    renderer.keyInput.off("paste", captureSelectionPaste)
  })
  const {
    turnCompletionController, cancelPendingTurnCompletion, recordTurnActivity, collapsedTurnIdsForAgent,
    setExpandedTurnState, applyCollapsedTurns, toggleTurn, toggleBlob, toggleAllBlobs,
    appendEntry, appendUserPrompt, appendSteeredPrompt, appendNotice,
    appendCloudNotice, appendProviderError, clearLocalBusyStateForAuthoritativeIdle, applyProviderActivity,
    markAssistantMessageCompleted, syncVisibleActivityLabel, appendProviderChunk, appendToolUpdate,
    queueTerminalOutputRecords, drainTerminalOutputRecords, clearTerminalOutputRecordTimer,
    setKernelTerminalOutputRecordProcessor,
  } = createCliTranscriptRuntimeComposition({
    batchUpdate: batch,
    client, formatError,
    scheduleTimer: startTimeout,
    clearTimer: clearTimeout,
    runUiBatch: (callback) => runUiBatch(callback),
    entries: () => entries,
    setEntries: (nextEntries) => {
      setEntries(reconcile(nextEntries))
    },
    entryCounter, setEntryCounter, sessionState, statusLine,
    setStatusLine, setWorking, setSubmitting, setStreamingAgentId,
    setAgentActivityLabels, setAgentBusyLatches, setProviderActivityLabel, setActiveStatusLabel,
    promptSubmissionAgentStateController, promptStopController, appendPromptEchoToSharedHistory, focusedAgentId,
    visibleTranscriptAgentId, responsePrimaryAgent, splitAgentResponseMode, isAttached,
    currentAgentPaneEntries: (agentId) => currentAgentPaneEntries(agentId),
    appendTranscriptEntryToAgentPane: (agentId, entry, turnIds) => {
      appendTranscriptEntryToAgentPane(agentId, entry, turnIds)
    },
    transcriptEntryProjectionController, transcriptTurnStateController, collapsedTurnIdsByAgent, setCollapsedTurnIdsByAgent,
    persistVisibleTranscriptEntries: (nextEntries) => {
      persistVisibleTranscriptEntries(nextEntries)
    },
    reconcileMountedTranscript: (currentEntries, nextEntries) => {
      reconcileMountedTranscript(currentEntries, nextEntries)
    },
    retainPromptFocus, transcriptScrollboxRefController, historyScrollRestoreController, primaryTranscriptRuntimeStore,
    clearAgentBusy, markAgentBusy, setWaitingRoomCloudNotice,
    renderSessionChromeBoundary: () => renderSessionChromeBoundary(),
    syncVisibleTranscriptPreview: () => syncVisibleTranscriptPreview(),
    updateSessionChrome: () => updateSessionChrome(),
    rebuildTranscript: () => rebuildTranscript(),
    focusedActivityLabel, logVisibleTranscriptOutput,
    updateTranscriptEntry: (entryId, text, sourceText) => {
      updateTranscriptEntry(entryId, text, sourceText)
    },
    setAgentTranscriptEntries: (agentId, nextEntries) => {
      setAgentTranscriptEntries(agentId, nextEntries)
    },
    DEFAULT_CONNECTED_STATUS,
  })

  const trackAgentFocusTransition = <T,>(operation: () => Promise<T>): Promise<T> =>
    agentFocusTransitionController.track(operation)

  const waitForPendingAgentFocusTransition = (): Promise<void> =>
    agentFocusTransitionController.wait()

  const footerFlashController = createFooterFlashController({
    delayMs: 10_000,
    scheduleTimer: startTimeout,
    clearTimer: clearTimeout,
    setFooterFlash,
    onFooterFlashChange: () => updateSessionChrome(),
  })
  // A transport error flash must not outlive the reconnect that resolved it.
  createEffect(on(daemonDisconnected, (disconnected) => {
    if (!disconnected) footerFlashController.clearIf(flash => flash.tone === "error" && flash.message.startsWith("kernel transport `"))
  }, { defer: true }))
  let blockedAccountTarget: {sessionId: string; agentId: string} | undefined
  const providerAccountRecovery = createProviderAccountRecoveryController({
    renderer,
    dimensions,
    actions: target => {
      const agent = (!target || target.sessionId === sessionState().id) ? sessionState().agents.find(candidate => candidate.id === (target?.agentId ?? focusedAgentId())) : undefined
      const provider = agent?.provider ?? startState().providerId
      const currentProfile = agent?.account_profile ?? startState().accountProfileId
      const alternative = providerAccountsForProvider(providerAccountsState(), provider)
        .find(profile => profile.auth_state === "authenticated" && profile.profile_id !== currentProfile
          && !providerAccountAdmissionBlocked(profile, Date.now(), agent?.model ?? startState().modelId))
      return [
        { label: "Open Provider Accounts", run: () => { setFatalError(null); void executeCommandCenterCommand("/provider accounts"); promptInputRefController.focus() } },
        { label: alternative ? `Switch account to ${alternative.label}` : "Switch account", run: () => {
          setFatalError(null)
          if (alternative) void Promise.resolve(applyAccountSelection(alternative.profile_id, target)).catch(error => flashFooter(formatError(error), "error"))
          else if (isAttached()) {
            const rejectedTarget = target ?? (agent ? {sessionId: sessionState().id, agentId: agent.id} : undefined)
            if (!rejectedTarget || rejectedTarget.sessionId !== sessionState().id) return
            const profiles = providerAccountsForProvider(providerAccountsState(), provider)
            if (!profiles.length) {
              void executeCommandCenterCommand("/provider accounts")
              promptInputRefController.focus()
              return
            }
            providerAccountRecovery.showAccountChoices(`Select an account for ${provider} agent ${rejectedTarget.agentId}.`, profiles.map(profile => ({
              label: `${profile.label} · ${profile.auth_state.replaceAll("_", " ")}`,
              run: () => { void applyAccountSelection(profile.profile_id, rejectedTarget).catch(error => flashFooter(formatError(error), "error")) },
            })))
          } else { setWaitingRoomState({ ...startState(), focus: "account" }); reconcileWaitingRoom(startState()) }
        } },
        { label: "Retry", run: () => {
          setFatalError(null)
          if (!isAttached() && !promptTextController.currentText().trim()) void startSessionFromWaitingRoomDefaults().catch(() => {})
          else void submitPrompt()
        } },
      ]
    },
  })
  const flashFooter = (message: string, tone: "info" | "error", display?: "toast") => {
    footerFlashController.flash(message, tone, display)
    if (tone === "error") providerAccountRecovery.show(message, blockedAccountTarget)
    blockedAccountTarget = undefined
  }
  onCleanup(providerAccountRecovery.close)
  void cloudClient.resume(() => presentCloudSignedOut({
    clearProfile: () => {
      setPreferencesState(current => mergeRelayCloudProfile(current, null))
      void saveRelayCloudProfile(null).catch(() => {})
    },
    clearDirectory: () => { setRemoteMachinesState([]); setRemoteKernelsState([]); setWaitingRoomInventoryStatus("ready") },
    notify: appendCloudNotice,
  }))
    .catch(() => flashFooter("Unable to read this terminal's Cloud profile", "error"))

  const promptAttachmentIntakeController = createPromptAttachmentIntakeController({
    client,
    cwd: () => process.cwd(),
    sessionState, attachmentState,
    promptInsertOffset: promptTextController.cursorOffset,
    addPendingPromptAttachments, clearPendingPromptAttachments, flashFooter,
  })
  const attachPromptFiles = promptAttachmentIntakeController.attachFiles
  const handleAttachmentCommand = promptAttachmentIntakeController.handleCommand

  const sessionStateApplyController = createSessionStateApplyController({
    getSession: sessionState,
    setSession: setSessionState,
    getFocusedAgentId: focusedAgentId,
    getCurrentResponseLayout: multiAgentResponseLayout,
    getLayoutPreference: () => preferencesState().ui?.multiAgentResponseLayout,
    setResponseLayout: setMultiAgentResponseLayout,
    getWorking: working,
    setWorking,
    getSubmitting: submitting,
    setSubmitting,
    clearSubmittingAgentId: promptSubmissionAgentStateController.clearSubmittingAgentId,
    getAgentBusyLatches: agentBusyLatches,
    getAgentActivityLabels: agentActivityLabels,
    setAgentActivityLabels, clearAgentBusy,
    getStreamingAgentId: streamingAgentId,
    setStreamingAgentId,
    getProviderActivityLabel: providerActivityLabel,
    setProviderActivityLabel,
    getActiveStatusLabel: activeStatusLabel,
    setActiveStatusLabel,
    getStatusLine: statusLine,
    setStatusLine,
    clearActiveToolLabels: primaryTranscriptRuntimeStore.clearActiveToolLabels,
    turnCompletion: turnCompletionController,
    cancelPendingTurnCompletion,
    promptStop: promptStopController,
    syncQueuedPromptEntries: (session) => syncQueuedPromptsForSession(session),
    syncVisibleActivityLabel: () => syncVisibleActivityLabel(),
    updateSessionChrome: () => updateSessionChrome(),
    refreshSplitPaneFocusRepaint: () => refreshSplitPaneFocusRepaint(),
  })
  const applySessionState = sessionStateApplyController.apply
  let appActions: ReturnType<typeof createCliAppActionsComposition>
  let userAppViews: ReturnType<typeof createCliUserAppViewsComposition>
  const kernelApprovals = createCliKernelApprovalComposition({
    client, renderer, session: sessionState, dimensions, themeRevision,
    attached: isAttached, flashFooter,
    connected: () => isAttached() && !daemonDisconnected(),
    kernelConnected: () => !daemonDisconnected(),
    currentFocus: currentFocusedRenderable,
    promptFocus: promptInputRefController.currentOrNull,
    closeOtherDialog: () => { appActions?.hide(); userAppViews?.hide(); closeActiveDialogOverlay() },
    applySession: applySessionState,
    notify: (message) => flashFooter(message, "info"),
    attachmentId: () => attachmentState()?.id ?? null,
  })

  userAppViews = createCliUserAppViewsComposition({
    client: () => (client as MutableLocalIpcClient).currentClient(), renderer, dimensions, themeRevision,
    currentFocus: currentFocusedRenderable, promptFocus: promptInputRefController.currentOrNull,
    notify: message => flashFooter(message, "info"), approvalOwnsInput: kernelApprovals.ownsInput,
  })

  appActions = createCliAppActionsComposition({
    client: () => (client as MutableLocalIpcClient).currentClient(), session: () => isAttached() ? sessionState().id : undefined,
    renderer, dimensions, themeRevision, currentFocus: currentFocusedRenderable,
    promptFocus: promptInputRefController.currentOrNull,
    closeOtherDialog: () => { userAppViews?.hide(); kernelApprovals.close(); closeActiveDialogOverlay() },
    appendNotice, flashFooter,
  })

  const runUiBatch = uiBatchController.run

  const {
    renderSplitPaneFooters, renderAgentInteractions, assignPromptMetaRef, requestTranscriptRender,
    setHistoryLoadingState, setSessionHydratingState, applyResponseLayout, refreshSplitPaneFocusRepaint,
    renderSessionChromeBoundary, updateSessionChrome,
    sessionChromeUpdateController: responseShellSessionChromeUpdateController,
    assignStatusIndicatorBox, assignFooterSummaryBox,
  } = createCliResponseShellComposition({
    renderer,
    scheduleTimer: startTimeout,
    clearTimer: clearTimeout,
    uiBatchController, splitPaneFooterRenderState, statusIndicatorRenderState, responsePaneRenderRefStore,
    transcriptScrollboxRefController, historyLoadingRenderController, scheduleResponsePaneRepaint, renderHistoryLoadingIndicator,
    transcriptEntryProjectionController, transcriptRenderDeferralController, isAttached,
    workflowScreenActive: () => workflowActions.workflowScreenActive(),
    maxAgentsPerScreen, responseVisibleAgents, focusedAgentId, providerRunState,
    getProviderAccountProfile: (provider, reference) => getProviderAccountProfile(client, provider, reference),
    currentProviderSelection, providerAccountsState, agentActivityLabels, streamingAgentId, agentBusyLatch,
    agentBusyLatches, sessionState, workspaceLiveSyncStatus, agentLocationLabel,
    workingAnimationFrame, activeInteractionForAgent,
    subAgentStripeForAgent: subAgents.stripeFor,
    askingAgentLabel: subAgents.askingAgentLabel,
    queuedPromptStripItemsForAgent: (agentId: string | null | undefined) => queuedPromptStripItemsForAgentId(agentId),
    selectedQueuedPromptIndexForAgent: (agentId: string | null | undefined) => selectedQueuedPromptIndexForAgent(agentId),
    onQueuedPromptAction: (item: QueuedPromptStripItem, action: "steer" | "cancel") =>
      handleQueuedPromptStripAction(item, action),
    onQueuedJobAction: (job, action) => {
      if (!isAttached()) return
      void performQueuedJobAction(client, sessionState().id, job, action).catch(error => appLogger?.error("queued_job_action_failed", { action, error: formatError(error) }))
    },
    interactionChoiceStore, providerLoginInteractions, promptUsageMeta, sessionHydrating, setSessionHydrating,
    setLoadingHistory, setHistoryLoadingMessage,
    rebuildTranscript: () => rebuildTranscript(),
    focusedStatusBadge, runtimeDebugLogger, logFocusedBadgeChange, splitAgentResponseMode,
    responsePaneRows, responsePaneSelection, workspaceScreenMode, multiAgentResponseLayout,
    terminalWidth: () => dimensions().width - roomWorkflowWidth(),
    responsePaneAgentSignature,
    clearAuxiliaryAgentPane: (agentId) => clearAuxiliaryAgentPane(agentId),
    unregisterAgentScrollbox: agentPaneRuntimeStore.unregisterScrollbox,
    getCurrentAuxiliaryAgentId: agentPaneRuntimeStore.getCurrentAuxiliaryAgentId,
    setCurrentAuxiliaryAgentId: agentPaneRuntimeStore.setCurrentAuxiliaryAgentId,
    registerAgentScrollbox: agentPaneRuntimeStore.registerScrollbox,
    rebuildAuxiliaryAgentPane: (agentId) => rebuildAuxiliaryAgentPane(agentId),
    rebuildEmptyAuxiliaryAgentPanes: () => rebuildEmptyAuxiliaryAgentPanes(),
    primaryTranscriptRuntimeStore, agentPaneEntries,
    replaceTranscriptEntries: (nextEntries, agentId) => replaceTranscriptEntries(nextEntries, agentId),
    logViewDebug, promptSubmissionAgentStateController, setAgentBusyLatches,
    providerRunStateSignal: providerRunState,
    working, activeStatusLabel, providerActivityLabel, syncPromptPlaceholder,
    fatalError, submitting, footerHint, connectedClientCount,
    multiAgentMode, sessionStatusMode, footerFlash, promptMetaParts,
  })
  subAgents.bindRender(() => { renderAgentInteractions(); renderHotkeysOverlay() })
  sessionChromeUpdateController = responseShellSessionChromeUpdateController

  const {
    clearAllAuxiliaryAgentPanes, clearAuxiliaryAgentPane, rebuildAuxiliaryAgentPane, rebuildEmptyAuxiliaryAgentPanes,
    persistVisibleTranscriptEntries,
    setAgentPanePreview, setAgentTranscriptEntries, currentAgentPaneEntries, hasTrailingUserPrompt,
    toggleAuxiliaryPaneTurn, toggleAuxiliaryPaneBlob, toggleAuxiliaryPaneDetails, syncVisibleTranscriptPreview, appendAgentPanePreview,
    appendTranscriptEntryToAgentPane, appendProviderChunkToAgentPane, appendToolUpdateToAgentPane, refreshAgentPanes,
    refreshAgentHistories,
    shouldRefreshAgentPanesForSessionChange,
  } = createCliAgentPaneComposition({
    client, renderer, isAttached, sessionHydrating, visibleTranscriptAgentId,
    visibleTranscriptEntries: transcriptEntryProjectionController.renderableEntries,
    agentPaneEntries, setAgentPaneEntries, setAgentPanePreviews, setCollapsedTurnIdsByAgent,
    setNextHistoryCursor, sessionState, focusedAgentId, maxAgentsPerScreen,
    splitAgentResponseMode, responsePrimaryAgent, collapsedTurnIdsByAgent, collapsedTurnIdsForAgent,
    setExpandedTurnState, applyCollapsedTurns, retainPromptFocus, formatError,
    agentPaneRuntimeStore, transcriptSyntaxStyleController, auxiliaryTranscriptSurfaceTone,
    onQueuedPromptAction: (entry, action) => handleQueuedPromptAction(entry, action),
    renderScheduler, primaryTranscriptRuntimeStore,
    replaceTranscriptEntries: (nextEntries, agentId) => replaceTranscriptEntries(nextEntries, agentId),
    setDeferredRoomNotices: (sessionId, agentId, notices) => setDeferredRoomNotices(sessionId, agentId, notices),
    applyResponseLayout,
  })

  onCleanup(recordPaneFirstFrame(renderer, () => primaryTranscriptRuntimeStore.transcriptRenderables.size > 0
    || responseVisibleAgents().some(agent => (agentPaneRuntimeStore.entryRenderables.get(agent.id)?.size ?? 0) > 0),
    () => [...primaryTranscriptRuntimeStore.transcriptRenderables.values()].map(value => value.entry), false, props.bootstrap.onTranscriptFrame,
    () => primaryTranscriptRuntimeStore.hasMountedSurface()
      || responseVisibleAgents().some(agent => agentPaneRuntimeStore.hasMountedSurface(agent.id)),
    () => client.requestStats()))
  const hydratedNotices = createHydratedNoticeDeduplicator()
  hydratedNotices.recordFromEntries(props.bootstrap.binding?.historyEntries ?? [])
  const {
    hydrateComposer, hydratePromptInputHistory, mountTranscriptEntry, reconcileMountedTranscript, updateTranscriptEntry, rebuildTranscript, flushDeferredRebuild,
    replaceTranscriptEntries, setDeferredRoomNotices, primeAttachedSessionBinding, bumpHistoryLoadGeneration, transcriptHistoryAutoloadController,
  } = createCliPrimaryTranscriptComposition({
    waitingRoomLaunchOwnershipRevision,
    applyWaitingRoomBootstrapDefaults: reconcileWaitingRoom,
    reconcileLaunchState,
    client,
    bootstrap: props.bootstrap,
    renderer, appLogger, formatError,
    scheduleTimer: startTimeout,
    isAttached, sessionHydrating, loadingHistory, nextHistoryCursor,
    setNextHistoryCursor, entryCounter, setEntryCounter, setHistoryLoadingState, setSessionHydratingState,
    onPrimeAttachedHistory: (nextEntries) => hydratedNotices.recordFromEntries(nextEntries),
    setEntries: (nextEntries) => {
      setEntries(reconcile(nextEntries))
    },
    promptHistoryEntries, promptHistoryIndex, promptHistoryDraft,
    setPromptHistoryEntries, setPromptHistoryIndex, setPromptHistoryDraft, setProviderCatalogState, setProviderRunState,
    setProviderCommandCatalogState, setTerminalCommandCatalogState, updateSessionChrome, flashFooter,
    applyAttachLaunch: (launch) => {
      if (launch.providerRun) setProviderRunState(launch.providerRun)
      if (launch.session) applySessionState(applyProviderRunProfileToSession(launch.session, providerRunState()))
      if (launch.issue === "credential_vault_locked") setStatusLine("Chariox vault locked. Run /credential vault manage.")
      updateSessionChrome()
    },
    reportAttachLaunchFailure: (message) => appendNotice(`Provider launch failed: ${message}`, "warning"),
    attachmentState, sessionState, selectedWorkflowId, selectedWorkflowNodeId,
    setSelectedWorkflowNodeId, selectedWorkflowComponent, setSelectedWorkflowComponent, setWorkflowInspectorMode,
    workflowScreenActive: () => workflowActions.workflowScreenActive(),
    workflowInspector, workspaceShellEntries, workspaceShellContext, startState,
    availableSessions, waitingRoomProjects, providerCatalogState, waitingRoomCloudNotice, waitingRoomInventoryStatus, preferencesState,
    relayStatusState, remoteMachinesState, remoteKernelsState, providerAccountsState, terminalsState,
    externalProviderSessionsState, externalProviderSessionsPageState, slicesState, waitingRoomTargets,
    themeRegistryState, transcriptScrollboxRefController, primaryTranscriptRuntimeStore, transcriptEntryProjectionController,
    visibleTranscriptAgentId, transcriptSyntaxStyleController, historyScrollRestoreController, transcriptTurnStateController,
    collapsedTurnIdsForAgent, syncVisibleTranscriptPreview, toggleTurn, toggleBlob,
    onQueuedPromptAction: (entry, action) => handleQueuedPromptAction(entry, action),
    primaryTranscriptSurfaceTone, requestTranscriptRender,
    requestRootRender: () => {
      ;(renderer as { requestRender?: () => void }).requestRender?.()
    },
    logViewDebug, splitAgentResponseMode, maxAgentsPerScreen,
    setAgentPaneEntries, setAgentPanePreview,
  })

  const queuedPromptController = createCliQueuedPromptController({
    client, sessionState, attachmentState, agentPaneEntries,
    setAgentPaneEntries, setAgentPanePreviews, visibleTranscriptAgentId, transcriptEntryProjectionController,
    replaceTranscriptEntries, renderAgentInteractions, applyResponseLayout, flashFooter,
    appendSteeredPrompt, applySessionState, updateSessionChrome, setAgentTranscriptEntries,
    currentAgentPaneEntries, isAttached, commandCenterOpen, focusedAgentId,
    formatError,
  })
  syncQueuedPromptsForSession = queuedPromptController.syncQueuedPromptsForSession
  handleQueuedPromptAction = queuedPromptController.handleQueuedPromptAction
  handleQueuedPromptStripAction = queuedPromptController.handleQueuedPromptStripAction
  queuedPromptStripItemsForAgentId = queuedPromptController.queuedPromptStripItemsForAgentId
  selectedQueuedPromptIndexForAgent = queuedPromptController.selectedQueuedPromptIndexForAgent
  handleQueuedPromptStripKey = queuedPromptController.handleQueuedPromptStripKey

  const workflowActions = createCliAppWorkflowActionComposition({
    client, originClientId: options.clientId,
    bindWorkflowNodeInstructionsEditor, workflowNodeInstructionsEditor, setWorkflowNodeInstructionsEditor,
    workflowScreenShowing, setWorkspaceScreenMode, rebuildTranscript,
    scheduleTimer: startTimeout,
    focusPromptInput: () => {
      promptInputRefController.focus()
    },
    setWorkflowInspectorMode, setSelectedWorkflowId, isAttached, sessionState,
    applySessionState, selectedWorkflowId, selectedWorkflowNodeId, setSelectedWorkflowNodeId,
    setSelectedWorkflowComponent, workspaceScreenMode, applyResponseLayout,
  })

  const agentPaneRuntimeResetController = createAgentPaneRuntimeResetController({
    clearRenderedPanes: clearAllAuxiliaryAgentPanes,
    clearCurrentAuxiliaryAgentIds: agentPaneRuntimeStore.clearCurrentAuxiliaryAgentIds,
  })
  const clearAgentPaneRuntime = agentPaneRuntimeResetController.reset

  const appFileInstaller = new AppFileInstaller(
    (request) => client.send(request),
    (progress) => flashFooter(formatInstallProgress(progress), "info"),
  )
  const appPublisherEnrollment = new AppPublisherEnrollment((request) => client.send(request), appendNotice)
  const appDevLoop = new AppDevLoop({
    send: (request) => client.send(request), installer: appFileInstaller, notice: appendNotice,
    isKernelLocal: () => isKernelOnThisMachine(sessionState().host_daemon_id ?? relayStatusState()?.daemon_id),
    currentSession: () => isAttached() ? sessionState().id : undefined,
  })
  let recordDaemonActivity: (activityType: string) => void = () => {}
  let settleKernelConnectionDisplay: () => void = () => {}
  let markKernelConnectionClosed: (message: string) => void = () => {}
  let handleKernelSessionUnavailable: (message: string) => Promise<void> | void = () => {}
  const {
    hydrateCurrentAttachedSession, kernelEventSubscriptionController, syncKernelEventSubscription, recoverAttachedSessionAfterKernelRestart, sessionBindingRepairInFlight, currentSessionEventBindingReady, syncValidatedKernelEventSubscription,
    transitionToNoSession, detachCurrentAttachment, rollbackAttachedSession, beginSessionSelection, isSessionSelecting, attachBinding, recoverProviderRun,
    requestExit, requestWaitingRoom,
  } = createCliSessionLifecycleComposition({
    client, options, appLogger, renderer,
    onKernelTransportRecovered: () => settleKernelConnectionDisplay(),
    onKernelTransportClosed: (message) => {
      markKernelConnectionClosed(message)
      void recoverAttachedSessionAfterKernelRestart()
    },
    drainAppInstall: async () => { await Promise.all([appDevLoop.dispose(), appFileInstaller.dispose(), appPublisherEnrollment.dispose()]) },
    sleep, formatError, supportsKernelEventStream, kernelConnected, closingStateController,
    isAttached, daemonDisconnected, attachmentState, sessionState,
    providerRunState, createdSessionState, startState, preferencesState,
    connectedClientCount, persistablePromptDraft, syncPromptTextSnapshot, flushPendingPromptDraftPersist,
    persistSessionPromptState, applySessionState, refreshAgentPanes, refreshSplitPaneFocusRepaint,
    maybeResize: (sessionId) => maybeResize(client, sessionId),
    catchUpAttachedSession: (sessionId, attachmentId, session) =>
      catchUpAttachedSession(client, sessionId, attachmentId, session, appLogger),
    primeAttachedSessionBinding, clearLocalBusyStateForAuthoritativeIdle,
    recordDaemonActivity: (activityType) => recordDaemonActivity(activityType),
    handleSessionUnavailable: (message) => handleKernelSessionUnavailable(message),
    currentModelId, currentVariantId, focusedAgentId, clearPendingPromptAttachments,
    clearActiveToolLabels: primaryTranscriptRuntimeStore.clearActiveToolLabels,
    clearAgentPaneRuntime, setDirectoryTreeState, replaceTranscriptEntries, applyResponseLayout,
    setWorkspaceScreenMode,
    resetPromptStop: () => {
      promptStopController.reset()
    },
    bumpHistoryLoadGeneration, reconcileWaitingRoom: reconcileLaunchState,
    refreshWaitingRoomData, applyWaitingRoomTransportClosed,
    requestRootRender: () => {
      ;(renderer as { requestRender?: () => void }).requestRender?.()
    },
    clearPromptInput: () => {
      promptInputRefController.clear()
    },
    blurPromptInput: () => {
      promptInputRefController.blur()
    },
    focusPromptInput: () => {
      promptInputRefController.focus()
    },
    setMultiAgentResponseLayout, setAttachmentState, setProviderRunState, setCenterMode,
    setCreatedSessionState, setSessionState, setProviderActivityLabel, setActiveStatusLabel,
    setAgentPaneEntries, setAgentPanePreviews, setAgentActivityLabels, setStreamingAgentId,
    setSubmitting, setWorking, setFatalError, setDaemonDisconnected,
    setNextHistoryCursor, setSessionHydratingState, setHistoryLoadingState, setStatusLine,
    availableSessions, setAvailableSessions,
    scheduleShortViewportHistoryCheck: () => transcriptHistoryAutoloadController.scheduleShortViewportCheck(),
    updateSessionChrome, appendNotice, flashFooter, logProviderRunDebug,
  })

  const roomWorkflows = createCliRoomWorkflowsComposition({
    client, clientId: options.clientId, preferences: props.bootstrap.preferences,
    session: sessionState, attached: isAttached, connected: kernelConnected,
    manage: id => workflowActions.openWorkflowTerminalPanel(id, "edit"),
    narrow: () => dimensions().width < 110, workflowScreenActive: workflowActions.workflowScreenActive, dialogOverlayOpen,
    showRoom: () => { if (workflowActions.workflowScreenActive()) workflowActions.toggleWorkspaceScreen() },
    focusAgents: () => promptInputRefController.focus(), blurAgents: () => promptInputRefController.blur(),
  })
  promptInputRefController.setFocusGuard(() => !roomWorkflows.ownsInput() || kernelApprovals.ownsInput())
  const roomWorkflowsVisible = roomWorkflows.visible
  createEffect(() => setRoomWorkflowWidth(roomWorkflowsVisible() && dimensions().width >= 110 ? 36 : 0))

  const {
    cycleFocusedInteractionChoice, executeCommandCenterCommand, handleCloudCommand, handlePromptKeyDown,
    handleSigint, requestPromptStop, submitFocusedInteractionChoice,
    submitPrompt, submitWorkspaceShellCommand,
  } = createCliAppCommandRoutingComposition({
    environmentSourceKernels: () => environmentSourceKernels(cloudClient, async () => relayStatusState()?.daemon_id ?? (await getRelayStatus(client)).daemon_id),
    userAppViews, appActions,
    bootstrapProviderLaunch: props.bootstrap.deferred?.providerLaunch,
    onProviderAccountPromptBlocked: (target: {sessionId: string; agentId: string}) => { blockedAccountTarget = target },
    providerAccountRecoveryOwnsInput: providerAccountRecovery.ownsInput,
    handleProviderAccountRecoveryKey: providerAccountRecovery.handleKey,
    handleRoomWorkflowsKey: roomWorkflows.handleKey,
    handleSubAgentsKey: subAgents.handleKey,
    roomWorkflowsOwnsInput: roomWorkflows.ownsInput,
    appHostTerminal: createAppHostTerminal(renderer),
    // The terminal program gets plain keys: kitty key reports would turn Ctrl-C into an escape sequence.
    roomTerminalScreen: (() => {
      let kittyKeyboard = false
      return {
        suspend: () => {
          kittyKeyboard = renderer.useKittyKeyboard
          if (kittyKeyboard) renderer.disableKittyKeyboard()
          renderer.suspend()
        },
        resume: () => {
          renderer.resume()
          if (kittyKeyboard) renderer.enableKittyKeyboard()
        },
      }
    })(),
    lastViewedAppHostOperationId: kernelApprovals.lastViewedAppHostOperationId,
    client, cloudClient, kernelConnected, options, appLogger, formatError, appFileInstaller, appDevLoop, appPublisherEnrollment,
    preferencesState, setPreferencesState, initialWorkspaceTarget, initialWorktreeTarget,
    pendingWorkspaceTarget, pendingWorktreeTarget, setPendingWorkspaceTarget, setPendingWorktreeTarget,
    isAttached, sessionHydrating, anyTurnWork, sessionState, attachmentState, providerRunState,
    currentModelId, currentVariantId, focusedAgentId, multiAgentResponseLayout,
    maxAgentsPerScreen, flashFooter, appendNotice, appendCloudNotice,
    readSecret: secretInput.readSecret,
    shortcutInputEnabled: () => !renderer.isDestroyed && !secretInput.isActive(),
    discardShortcutInput: discardCopyInput,
    flushTextSelectionRebuild: flushDeferredRebuild,
    hasPromptSelection: () => promptInputRefController.isFocused() && Boolean(promptInputRefController.current()?.hasSelection()),
    showProviderLoginLink: providerLoginLink, providerLoginInteractions,
    attachBinding, beginSessionSelection, isSessionSelecting, transitionToNoSession, applyProviderSelection, applyAccountSelection, applyModelSelection,
    applyVariantSelection, applyModeSelection, applyPermissionSelection,
    currentExecutionMode: () => startState().executionMode ?? "build",
    currentPermissionLevel: () => startState().permissionLevel ?? "yolo",
    refreshWaitingRoomData, editWaitingRoomWorkspace, setSlicesState, setMultiAgentResponseLayout,
    applyResponseLayout, applySessionState, refreshAgentPanes, setWorkspaceLiveSyncStatus,
    ...workflowActions,
    rebuildTranscript,
    requestRootRender: () => {
      ;(renderer as { requestRender?: () => void }).requestRender?.()
    },
    scheduleTimer: startTimeout,
    logViewDebug, describeRenderableDebug, currentFocusedRenderable, trackAgentFocusTransition,
    setProviderRunState, resolveSessionAgent, selectedWorkflowId, setSelectedWorkflowId,
    setSelectedWorkflowNodeId, refreshSplitPaneFocusRepaint, recordPromptAreaHistoryEntry, promptTextController,
    setPromptHistoryIndex, setPromptHistoryDraft, clearCommandCenter, requestExit,
    requestWaitingRoom, promptStopController, handleAttachmentCommand, workspaceShellContext,
    setWorkspaceShellContext, workspaceShellEntryCounter, setWorkspaceShellEntryCounter, setWorkspaceShellEntries,
    workflowPromptState, workflowInspectorMode, setWorkflowInspectorMode, selectedWorkflowNodeId,
    selectedWorkflowComponent, pendingAttachments, beginSubmittedPromptUi, restoreFailedPromptUi,
    focusedBackendProvider, workflowScreenShowing, waitForPendingAgentFocusTransition, primaryTranscriptRuntimeStore,
    setProviderActivityLabel, setActiveStatusLabel, appendUserPrompt, setStreamingAgentId,
    setWorking, updateSessionChrome, promptSubmissionAgentStateController, clearAgentBusy,
    setSubmitting, setFatalError, setStatusLine, promptInputRefController,
    ensureBackgroundPollersStarted: () => ensureBackgroundPollersStarted(),
    workflowNodeInstructionsEditor,
    openWorkflowNodeInstructionsEditor: workflowActions.openWorkflowNodeInstructionsEditor,
    closeWorkflowNodeInstructionsEditor: workflowActions.closeWorkflowNodeInstructionsEditor,
    focusedAgentInteraction, interactionChoiceStore, renderAgentInteractions, handleHotkeysToggleShortcut,
    handleKernelApprovalKey: (event: import("./kernel-approval-controller.js").KernelApprovalKey) => appActions?.handleKey(event) || kernelApprovals.handleKey(event) || userAppViews?.handleKey(event) || false,
    openKernelApprovals: kernelApprovals.openFromCommand,
    showPasskeyPrompt: kernelApprovals.showPasskeyPrompt,
    kernelApprovalOwnsInput: () => kernelApprovals.ownsInput() || Boolean(appActions?.ownsInput()) || Boolean(userAppViews?.ownsInput()),
    hydrateComposer, hydratePromptInputHistory, dialogOverlayOpen, closeActiveDialogOverlay, activePrompt, handleCommandCenterKey,
    handleQueuedPromptKey: handleQueuedPromptStripKey,
    commandCenterOpen, promptHistoryIndex, promptHistoryDraft, navigatePromptHistoryInput,
    visibleTranscriptEntries, transcriptScrollboxRefController, commandCenterController, startState,
    availableSessions, waitingRoomProjects, waitingRoomTargets, providerCatalogState, relayStatusState, remoteMachinesState,
    setRemoteMachinesState, remoteKernelsState, providerAccountsState, terminalsState, slicesState,
    themeRegistryState, reconcileWaitingRoom, setWaitingRoomState, applyWaitingRoomSessionLifecycleAction,
    restoreWaitingRoomProject, renameWaitingRoomProject,
    activateWaitingRoom, startSessionFromWaitingRoomDefaults, handleSessionBrowserKey,
    openProjectEnvironment, handleProjectEnvironmentKey, openSessionProcesses, handleSessionProcessesKey, confirmProcessStop,
    handleManagedMachineDialogKey, openManagedMachineDialog,
    toggleWorkspaceScreen: workflowActions.toggleWorkspaceScreen,
    toggleTranscriptDetails: () => toggleFocusedTranscriptDetails({
      focusedAgentId, visibleAgentId: visibleTranscriptAgentId,
      primary: toggleAllBlobs, auxiliary: toggleAuxiliaryPaneDetails,
    }),
    cycleWorkflowCanvasNode: workflowActions.cycleWorkflowCanvasNode,
    replayCopyKey, copyPromptSelection, removePromptAttachmentsForEdit, removeLastPendingPromptAttachment,
  })

  const {
    recordDaemonActivity: runtimeRecordDaemonActivity,
    applyKernelTransportClosed: runtimeApplyKernelTransportClosed,
    applyKernelTransportResumed: runtimeApplyKernelTransportResumed,
    handleKernelSessionUnavailable: runtimeHandleKernelSessionUnavailable,
    ensureBackgroundPollersStarted,
    processKernelTerminalOutputRecord: runtimeProcessKernelTerminalOutputRecord,
  } = createCliAppProcessRuntimeComposition({
    client, options, appLogger, formatError,
    flashFooter, handleSigint,
    clearTerminalOutputRecordTimer,
    workspaceScreenMode,
    workflowScreenActive: workflowActions.workflowScreenActive,
    daemonDisconnected, statusLine, sessionState, focusedAgentId,
    agentActivityLabels, streamingAgentId, agentBusyLatch, isAttached,
    startState, setWaitingRoomState, availableSessions, waitingRoomProjects, providerCatalogState,
    applyWaitingRoomSessionLifecycleAction, restoreWaitingRoomProject, renameWaitingRoomProject,
    waitingRoomCloudNotice, waitingRoomInventoryStatus, relayStatusState, remoteMachinesState,
    remoteKernelsState, terminalsState, externalProviderSessionsState, externalProviderSessionsPageState,
    slicesState, waitingRoomTargets, themeRegistryState, selectedWorkflowId,
    providerAccountsState,
    selectedWorkflowNodeId, workspaceShellContext, workspaceShellEntries,
    transcriptEntries: () => entries,
    agentPaneEntries,
    queuedPromptStripItemsForAgent: (agentId: string | null | undefined) => queuedPromptStripItemsForAgentId(agentId),
    selectedQueuedPromptIndexForAgent: (agentId: string | null | undefined) => selectedQueuedPromptIndexForAgent(agentId),
    onQueuedPromptAction: (item: QueuedPromptStripItem, action: "steer" | "cancel") =>
      handleQueuedPromptStripAction(item, action),
    footerFlash,
    getInteractionChoiceSelection: interactionChoiceStore.getSelectedIndex,
    getInteractionCustomReply: interactionChoiceStore.getStoredCustomReply,
    isInteractionCustomEditing: interactionChoiceStore.isCustomEditing,
    setInteractionCustomReply: interactionChoiceStore.setCustomReply,
    setInteractionCustomEditing: interactionChoiceStore.setCustomEditing,
    kernelConnected, setWorkspaceScreenMode, rebuildTranscript, applyResponseLayout,
    showWorkflowScreen: workflowActions.showWorkflowScreen,
    submitWorkspaceShellCommand, attachmentState, setPromptText, submitPrompt,
    activateWaitingRoom, requestWaitingRoom, connectDetachedKernelFromWaitingRoom, refreshWaitingRoomData,
    submitFocusedInteractionChoice, cycleFocusedInteractionChoice, toggleTurn,
    toggleAgentPaneTurn: toggleAuxiliaryPaneTurn,
    toggleBlob,
    toggleAgentPaneBlob: toggleAuxiliaryPaneBlob,
    requestExit, sleep, closingStateController, supportsKernelEventStream,
    resizeSession: (sessionId: string) => maybeResize(client, sessionId),
    setDaemonDisconnected, setStatusLine, updateSessionChrome, appendNotice,
    working, recoverProviderRun, recordTurnActivity, resolveTerminalRecordAgentId,
    setStreamingAgentId, markAgentBusy, splitAgentResponseMode, visibleTranscriptAgentId,
    hasTrailingUserPrompt, currentAgentPaneEntries, appendTranscriptEntryToAgentPane, appendProviderChunkToAgentPane,
    appendToolUpdateToAgentPane, setAgentActivityLabel, agentActivityLabel, setProviderActivityLabel,
    applyProviderActivity, syncVisibleActivityLabel, appendEntry, appendProviderChunk,
    appendToolUpdate, appendProviderError, syncVisibleTranscriptPreview, appendAgentPanePreview,
    markAssistantMessageCompleted, providerRunState, shouldRefreshAgentPanesForSessionChange, applySessionState,
    logProviderRunDebug, setProviderRunState, refreshAgentPanes, refreshAgentHistories,
    catchUpAttachedSession: (sessionId: string, attachmentId: string, session: RuntimeSession) =>
      catchUpAttachedSession(client, sessionId, attachmentId, session, appLogger),
    getSessionState: (sessionId: string) => getSessionState(client, sessionId),
    getWorkspaceLiveSyncStatus: (sessionId: string) => getWorkspaceLiveSyncStatus(client, sessionId),
    setWorkspaceLiveSyncStatus,
    tryGetProviderRun: (providerRunId: string) => tryGetProviderRun(client, providerRunId, appLogger),
    clearLocalBusyStateForAuthoritativeIdle,
    attachToSession: (sessionId: string) => attachToSession(client, sessionId, options.clientId),
    setAttachmentState, kernelEventSubscriptionController, syncKernelEventSubscription, transitionToNoSession,
    queueTerminalOutputRecords, drainTerminalOutputRecords, scheduleSharedPromptInputHistoryRefresh,
    handleWaitingRoomRefresh: refreshWaitingRoomData,
    applyWaitingRoomTransportClosed, applyWaitingRoomRowsChanged, applyRelayStatusChanged, applyRemoteMachinesChanged, applyProviderCatalogChanged,
    applySlicesChanged, recoverAttachedSessionAfterKernelRestart, sessionBindingRepairInFlight, currentSessionEventBindingReady, syncValidatedKernelEventSubscription, setFatalError,
    pumpTerminalOutput: (sessionId: string, attachmentId: string) => pumpTerminalOutput(client, sessionId, attachmentId),
    pollRuntimeNotices: (sessionId: string, attachmentId: string) => pollRuntimeNotices(client, sessionId, attachmentId),
    consumeHydratedNotice: hydratedNotices.consume,
    finishHydratedNoticeCatchup: hydratedNotices.finishInitialCatchup,
    promptInputRefController, transcriptScrollboxRefController, primaryTranscriptRuntimeStore, syncPromptPlaceholder,
    logViewDebug, footerFlashController, clearPendingPromptDraftPersist, cancelPendingTurnCompletion,
    sessionChromeUpdateController, promptInputHistoryRefreshController, transcriptHistoryAutoloadController, setWorkingAnimationFrame,
    sessionStatusMode, workspaceLiveSyncStatus, renderSplitPaneFooters, hydrateCurrentAttachedSession,
  })
  settleKernelConnectionDisplay = () => runtimeApplyKernelTransportResumed(true)
  markKernelConnectionClosed = runtimeApplyKernelTransportClosed
  recordDaemonActivity = runtimeRecordDaemonActivity
  handleKernelSessionUnavailable = runtimeHandleKernelSessionUnavailable
  setKernelTerminalOutputRecordProcessor(runtimeProcessKernelTerminalOutputRecord)

  createCliViewPersistence({ client, renderer, viewport: transcriptScrollboxRefController.current, covered: () => Boolean(props.bootstrap.isTranscriptViewCovered?.() || dialogOverlayOpen() || renderer.root.findDescendantById("secret-input") || responseVisibleAgents().some(agent => activeInteractionForAgent(agent.id))), session: sessionState, agentId: visibleTranscriptAgentId, entries: visibleTranscriptEntries, attached: isAttached })

  return (
    <CliAppWorkspaceView
      roomWorkflowsVisible={roomWorkflowsVisible}
      roomWorkflowsAvailable={() => { roomWorkflows.revision(); return roomWorkflows.controller.available }}
      roomWorkflowsOpen={roomWorkflows.open}
      roomWorkflowsFocused={roomWorkflows.ownsInput}
      subAgentsVisible={subAgents.viewVisible}
      subAgentsPane={() => <SubAgentsPane controller={subAgents.controller} revision={subAgents.revision} width={dimensions().width >= 110 ? 36 : 32}
        onFocus={agentId => subAgents.controller.chooseRow(agentId)} />}
      roomWorkflowsPane={() => <RoomWorkflowsPane controller={roomWorkflows.controller} revision={roomWorkflows.revision} width={dimensions().width >= 110 ? 36 : dimensions().width}
        onFocus={() => { roomWorkflows.controller.focus(true); promptInputRefController.blur() }}
        onAgents={() => { roomWorkflows.controller.focus(false); promptInputRefController.focus() }} />}
      width={dimensions().width}
      height={dimensions().height}
      fatalError={fatalError() !== null}
      themeRevision={themeRevision()}
      responsePaneRows={responsePaneRows}
      promptPlaceholder={promptPlaceholder()}
      promptInputMaxHeight={promptInputMaxHeight()}
      promptAreaBackground={promptAreaBackground()}
      handleRootMouseUp={() => {
        if (!kernelApprovals.ownsInput() && !appActions?.ownsInput() && !userAppViews?.ownsInput() && !providerAccountRecovery.ownsInput() && !roomWorkflows.ownsInput()) retainPromptFocus()
        // OpenTUI finishes or clears the selection after this handler returns.
        startTimeout(flushDeferredRebuild, 0)
      }}
      handlePromptSelectionSurfaceMouseUp={handlePromptSelectionSurfaceMouseUp}
      responsePaneRenderRefStore={responsePaneRenderRefStore}
      historyLoadingRenderController={historyLoadingRenderController}
      transcriptScrollboxRefController={transcriptScrollboxRefController}
      commandCenterController={commandCenterController}
      promptInputRefController={promptInputRefController}
      promptTextController={promptTextController}
      assignPromptMetaRef={assignPromptMetaRef}
      assignStatusIndicatorBox={assignStatusIndicatorBox}
      assignFooterSummaryBox={assignFooterSummaryBox}
      assignDialogOverlayBox={assignDialogOverlayBox}
      assignKernelApprovalBox={kernelApprovals.assignBox}
      assignKernelApprovalBanner={kernelApprovals.assignBanner}
      assignSudoBand={kernelApprovals.assignSudoBand}
      assignPasskeyPopupBox={kernelApprovals.assignPopupBox}
      assignPasskeyPopupBanner={kernelApprovals.assignPopupBanner}
      assignProviderAccountRecoveryBox={providerAccountRecovery.assignBox}
      kernelApprovalOwnsInput={() => kernelApprovals.ownsInput() || Boolean(appActions?.ownsInput()) || Boolean(userAppViews?.ownsInput())}
      handlePromptKeyDown={handlePromptKeyDown}
      handlePromptContentChange={handlePromptContentChange}
      focusedAgentInteraction={focusedAgentInteraction}
      submitFocusedInteractionChoice={submitFocusedInteractionChoice}
      commandCenterOpen={commandCenterOpen}
      selectCommandCenterFromSubmit={selectCommandCenterFromSubmit}
      submitPrompt={submitPrompt}
      logViewDebug={logViewDebug}
      applyResponseLayout={applyResponseLayout}
      renderHistoryLoadingIndicator={renderHistoryLoadingIndicator}
      rebuildTranscript={rebuildTranscript}
      ensureBackgroundPollersStarted={ensureBackgroundPollersStarted}
      renderAgentInteractions={renderAgentInteractions}
      renderSplitPaneFooters={renderSplitPaneFooters}
      renderCommandCenter={renderCommandCenter}
      syncPromptPlaceholder={syncPromptPlaceholder}
      setPromptText={setPromptText}
      syncPromptTextSnapshot={syncPromptTextSnapshot}
      refreshPromptAttachmentHighlights={refreshPromptAttachmentHighlights}
      updateSessionChrome={updateSessionChrome}
      renderHotkeysOverlay={renderHotkeysOverlay}
    />
  )
}
