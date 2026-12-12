import { createWaitingRoomBootstrapDefaultsController } from "./waiting-room-bootstrap-defaults.js"
import type { TranscriptEntry } from "./cli-types.js"
import { onMount } from "solid-js"

import { createAttachedSessionPrimeController } from "./attached-session-prime-controller.js"
import { createDeferredBootstrapController } from "./deferred-bootstrap-controller.js"
import { clampScrollTop } from "./history-viewport.js"
import { followWaitingRoomFocus } from "./waiting-room-scroll.js"
import { createPrimaryTranscriptEntryController } from "./primary-transcript-entry-controller.js"
import { createPrimaryTranscriptRenderController } from "./primary-transcript-render-controller.js"
import { getSessionHistoryOutline } from "./session-history-api.js"
import { createTranscriptHistoryAutoloadController } from "./transcript-history-autoload-controller.js"
import { hydrateSessionHistoryOutlineAgentEntries } from "@chariox/kernel-client/session-history-transcript"
import { reindexTranscriptEntries } from "@chariox/kernel-client/transcript-entry-state"
import {
  buildTranscriptEntryRenderable,
  transcriptRenderMode,
} from "./transcript-render.js"
import {
  buildEmptyTranscriptRenderable,
  buildLoadingTranscriptRenderable,
  buildNoSessionRenderable,
  buildWorkflowOutlineRenderable,
} from "./workspace-renderables.js"

import { relayCloudProfile } from "./preferences.js"
import { waitingRoomAllocationRemoteState } from "./waiting-room-machine-allocation.js"

type AnyFn = (...args: any[]) => any

export type CliPrimaryTranscriptCompositionDeps = {
  client: any
  bootstrap: any
  renderer: any
  appLogger: any
  formatError: AnyFn
  scheduleTimer: AnyFn
  isAttached: AnyFn
  sessionHydrating: AnyFn
  loadingHistory: AnyFn
  nextHistoryCursor: AnyFn
  setNextHistoryCursor: AnyFn
  entryCounter: AnyFn
  setEntryCounter: AnyFn
  setHistoryLoadingState: AnyFn
  setSessionHydratingState: AnyFn
  setEntries: AnyFn
  onPrimeAttachedHistory?: (entries: TranscriptEntry[]) => void
  setPromptHistoryEntries: AnyFn
  promptHistoryEntries?: AnyFn
  promptHistoryIndex?: AnyFn
  promptHistoryDraft?: AnyFn
  setPromptHistoryIndex: AnyFn
  setPromptHistoryDraft: AnyFn
  setProviderCatalogState: AnyFn
  setProviderRunState: AnyFn
  setProviderCommandCatalogState: AnyFn
  setTerminalCommandCatalogState: AnyFn
  updateSessionChrome: AnyFn
  applyAttachLaunch: AnyFn
  reportAttachLaunchFailure: AnyFn
  flashFooter: AnyFn
  attachmentState: AnyFn
  sessionState: AnyFn
  selectedWorkflowId: AnyFn
  selectedWorkflowNodeId: AnyFn
  setSelectedWorkflowNodeId: AnyFn
  selectedWorkflowComponent: AnyFn
  setSelectedWorkflowComponent: AnyFn
  setWorkflowInspectorMode: AnyFn
  workflowScreenActive: AnyFn
  workflowInspector: AnyFn
  workspaceShellEntries: AnyFn
  workspaceShellContext: AnyFn
  waitingRoomLaunchOwnershipRevision?: AnyFn
  applyWaitingRoomBootstrapDefaults?: AnyFn
  reconcileLaunchState?: AnyFn
  startState: AnyFn
  availableSessions: AnyFn
  waitingRoomProjects: AnyFn
  providerCatalogState: AnyFn
  waitingRoomCloudNotice: AnyFn
  waitingRoomInventoryStatus: AnyFn
  preferencesState: AnyFn
  relayStatusState: AnyFn
  remoteMachinesState: AnyFn
  remoteKernelsState: AnyFn
  providerAccountsState: AnyFn
  terminalsState: AnyFn
  externalProviderSessionsState: AnyFn
  externalProviderSessionsPageState: AnyFn
  slicesState: AnyFn
  waitingRoomTargets: AnyFn
  themeRegistryState: AnyFn
  transcriptScrollboxRefController: {
    current: AnyFn
  }
  primaryTranscriptRuntimeStore: {
    getEmptyRenderable: AnyFn
    setEmptyRenderable: AnyFn
    transcriptRenderables: any
    clearTools: AnyFn
    setMountedTranscriptAgentId: AnyFn
    setLastScrollTop: AnyFn
    getLastScrollTop: AnyFn
  }
  transcriptEntryProjectionController: {
    renderableEntries: AnyFn
  }
  visibleTranscriptAgentId: AnyFn
  transcriptSyntaxStyleController: {
    current: AnyFn
  }
  historyScrollRestoreController: {
    restorePrependedHistory: AnyFn
    isRestoring: AnyFn
  }
  transcriptTurnStateController: {
    setCurrentTurnId: AnyFn
    setNextTurnId: AnyFn
  }
  collapsedTurnIdsForAgent: AnyFn
  syncVisibleTranscriptPreview: AnyFn
  toggleTurn: AnyFn
  toggleBlob: AnyFn
  onQueuedPromptAction: AnyFn
  primaryTranscriptSurfaceTone: AnyFn
  requestTranscriptRender: AnyFn
  requestRootRender: AnyFn
  logViewDebug: AnyFn
  splitAgentResponseMode: AnyFn
  maxAgentsPerScreen: AnyFn
  setAgentPaneEntries: AnyFn
  setAgentPanePreview: AnyFn
}

export function createCliPrimaryTranscriptComposition(deps: CliPrimaryTranscriptCompositionDeps) {
  // Every rebuild of the waiting room keeps its highlighted row on screen once the new layout is drawn.
  const followedWaitingRoom = <TView>(view: TView): TView => {
    followWaitingRoomFocus(deps.renderer, deps.transcriptScrollboxRefController.current)
    return view
  }
  const waitingRoomRemoteTargets = () => {
    const targets = deps.waitingRoomTargets()
    const machineAllocationCapability = targets.machineAllocationCapability
    return {
      ...(targets.workspaceId ? { workspaceId: targets.workspaceId } : {}),
      ...(targets.worktreeId ? { worktreeId: targets.worktreeId } : {}),
      ...waitingRoomAllocationRemoteState(machineAllocationCapability),
    }
  }
  const primaryTranscriptRenderController = createPrimaryTranscriptRenderController({
    // A zero-length click selection holds nothing worth preserving.
    preserveTextSelection: () => {
      const selection = deps.renderer.getSelection()
      return !deps.isAttached() && Boolean(selection && (selection.isDragging || selection.getSelectedText()))
    },
    textSelectionView: () => !deps.isAttached(),
    getScrollbox: deps.transcriptScrollboxRefController.current,
    getEmptyRenderable: deps.primaryTranscriptRuntimeStore.getEmptyRenderable,
    setEmptyRenderable: deps.primaryTranscriptRuntimeStore.setEmptyRenderable,
    renderables: deps.primaryTranscriptRuntimeStore.transcriptRenderables,
    visibleEntries: deps.transcriptEntryProjectionController.renderableEntries,
    workflowScreenActive: () => deps.workflowScreenActive(),
    showWorkflowOutline: () => deps.isAttached() && deps.workflowScreenActive(),
    buildWorkflowRenderable: () => buildWorkflowOutlineRenderable(deps.renderer, {
      workflows: deps.sessionState().workflows ?? [],
      agents: deps.sessionState().agents,
      workflowRuns: deps.sessionState().workflow_runs ?? [],
      workflowRuntimeInstances: deps.sessionState().workflow_runtime_instances ?? [],
      selectedWorkflowId: deps.selectedWorkflowId(),
      selectedNodeId: deps.selectedWorkflowNodeId(),
      selectedComponent: deps.selectedWorkflowComponent(),
      onSelectNode: (nodeId) => {
        deps.setSelectedWorkflowNodeId(nodeId)
        deps.setSelectedWorkflowComponent(nodeId ? { kind: "node", id: nodeId } : { kind: "workflow" })
        deps.setWorkflowInspectorMode(nodeId ? "trace" : "logs")
        rebuildTranscript()
      },
      onSelectComponent: (selection, backingNodeId) => {
        deps.setSelectedWorkflowComponent(selection)
        deps.setSelectedWorkflowNodeId(backingNodeId)
        deps.setWorkflowInspectorMode(selection.kind === "workflow" ? "logs" : "trace")
        rebuildTranscript()
      },
      inspector: deps.workflowInspector(),
      transcriptRendering: {
        syntaxStyle: deps.transcriptSyntaxStyleController.current(),
        onToggleTurn: deps.toggleTurn,
        onToggleBlob: deps.toggleBlob,
        surfaceTone: deps.primaryTranscriptSurfaceTone(),
      },
    }),
    buildEmptyRenderable: () => deps.sessionHydrating()
      ? buildLoadingTranscriptRenderable(deps.renderer, deps.sessionState().alias?.trim() || deps.sessionState().id)
      : deps.isAttached()
        ? buildEmptyTranscriptRenderable(deps.renderer)
        : followedWaitingRoom(buildNoSessionRenderable(deps.renderer, deps.startState(), deps.availableSessions(), deps.providerCatalogState(), {
        ...waitingRoomRemoteTargets(),
        collaborationBackend: relayCloudProfile(deps.preferencesState()) ? "cloud" : deps.relayStatusState()?.configured ? "relay" : "local",
        cloudNotice: deps.waitingRoomCloudNotice(),
        inventoryStatus: deps.waitingRoomInventoryStatus(),
        loadingFrame: deps.startState().introStep,
        relay: deps.relayStatusState(),
        machines: deps.remoteMachinesState(),
        kernels: deps.remoteKernelsState(),
        providerAccounts: deps.providerAccountsState(),
        terminals: deps.terminalsState(),
        externalProviderSessions: deps.externalProviderSessionsState(),
        externalProviderSessionsHasMore: deps.externalProviderSessionsPageState().hasMore,
        externalProviderSessionsNextCursor: deps.externalProviderSessionsPageState().nextCursor,
        slices: deps.slicesState(),
        projects: deps.waitingRoomProjects(),
      }, deps.waitingRoomTargets(), deps.themeRegistryState())),
    buildEntryRenderable: (entry) => buildTranscriptEntryRenderable(
      deps.renderer,
      entry,
      deps.transcriptSyntaxStyleController.current(),
      deps.toggleTurn,
      deps.toggleBlob,
      deps.primaryTranscriptSurfaceTone(),
      deps.onQueuedPromptAction,
    ),
    renderMode: transcriptRenderMode,
    requestTranscriptRender: deps.requestTranscriptRender,
    requestRendererRender: deps.requestRootRender,
    shouldResetEmptyScrollTop: deps.isAttached,
    clampScrollTop,
    setLastScrollTop: deps.primaryTranscriptRuntimeStore.setLastScrollTop,
    logViewDebug: deps.logViewDebug,
  })
  const mountTranscriptEntry = primaryTranscriptRenderController.mountEntry
  const reconcileMountedTranscript = primaryTranscriptRenderController.reconcileMountedTranscript
  const updateTranscriptEntry = primaryTranscriptRenderController.updateEntry
  const rebuildTranscript = primaryTranscriptRenderController.rebuildTranscript

  const primaryTranscriptEntryController = createPrimaryTranscriptEntryController({
    getScrollbox: deps.transcriptScrollboxRefController.current,
    getEntries: deps.transcriptEntryProjectionController.renderableEntries,
    getVisibleTranscriptAgentId: deps.visibleTranscriptAgentId,
    collapsedTurnIdsForAgent: deps.collapsedTurnIdsForAgent,
    clearToolState: deps.primaryTranscriptRuntimeStore.clearTools,
    setEntries: deps.setEntries,
    setEntryCounter: deps.setEntryCounter,
    setCurrentTurnId: deps.transcriptTurnStateController.setCurrentTurnId,
    setNextTurnId: deps.transcriptTurnStateController.setNextTurnId,
    setMountedTranscriptAgentId: deps.primaryTranscriptRuntimeStore.setMountedTranscriptAgentId,
    setLastScrollTop: deps.primaryTranscriptRuntimeStore.setLastScrollTop,
    rebuildTranscript,
    syncVisibleTranscriptPreview: deps.syncVisibleTranscriptPreview,
    restorePrependedHistory: (request) => deps.historyScrollRestoreController.restorePrependedHistory(request),
  })
  const replaceTranscriptEntries = (nextEntries: TranscriptEntry[], agentId?: string | null) => {
    primaryTranscriptEntryController.replaceEntries(nextEntries, agentId)
  }
  const prependTranscriptEntries = primaryTranscriptEntryController.prependEntries

  const hasMoreVisibleHistory = () => {
    const cursorState = deps.nextHistoryCursor()
    const visibleAgentId = deps.visibleTranscriptAgentId()
    return Boolean(
      cursorState
        && visibleAgentId
        && cursorState.agentId === visibleAgentId,
    )
  }

  const pendingRoomNoticesByKey = new Map<string, import("@chariox/kernel-client/kernel-types").SessionHistoryPageEntry[]>()
  const setDeferredRoomNotices = (
    sessionId: string,
    agentId: string,
    notices: import("@chariox/kernel-client/kernel-types").SessionHistoryPageEntry[],
  ) => {
    const key = `${sessionId}\u0000${agentId}`
    if (notices.length > 0) {
      pendingRoomNoticesByKey.set(key, [...notices])
    } else {
      pendingRoomNoticesByKey.delete(key)
    }
  }

  const loadOlderVisibleHistory = async () => {
    const cursorState = deps.nextHistoryCursor()
    const visibleAgentId = deps.visibleTranscriptAgentId()
    const session = deps.sessionState()
    if (!cursorState || !visibleAgentId || cursorState.agentId !== visibleAgentId || !session?.id) {
      return false
    }

    deps.setHistoryLoadingState(true)
    try {
      const outline = await getSessionHistoryOutline(
        deps.client,
        session.id,
        [visibleAgentId],
        4,
        cursorState.cursor,
      )
      const outlineAgent = outline.agents.find((agent) => agent.agent_id === visibleAgentId)
      deps.setNextHistoryCursor(
        outlineAgent?.next_cursor
          ? { agentId: visibleAgentId, cursor: outlineAgent.next_cursor }
          : null,
      )
      const reachedOldest = !outlineAgent?.next_cursor
      const deferredKey = `${session.id}\u0000${visibleAgentId}`
      const oldestRoomNotices = reachedOldest
        ? pendingRoomNoticesByKey.get(deferredKey)
        : undefined
      if (reachedOldest) {
        pendingRoomNoticesByKey.delete(deferredKey)
      }
      const hydratedOlderEntries = outlineAgent
        ? hydrateSessionHistoryOutlineAgentEntries(
            outlineAgent,
            oldestRoomNotices?.length
              ? { roomNotices: oldestRoomNotices }
              : undefined,
          )
        : []
      const olderEntries = hydratedOlderEntries
      if (olderEntries.length === 0) {
        return false
      }
      await prependTranscriptEntries(reindexTranscriptEntries(olderEntries, deps.entryCounter()))
      return true
    } catch (error) {
      deps.appLogger?.warn("failed to load older transcript history", {
        error: deps.formatError(error),
        sessionId: session.id,
        agentId: visibleAgentId,
      })
      deps.setHistoryLoadingState(false, "Failed to load older history.")
      return false
    } finally {
      if (deps.loadingHistory()) {
        deps.setHistoryLoadingState(false)
      }
    }
  }

  const attachedSessionPrimeController = createAttachedSessionPrimeController({
    splitAgentResponseMode: deps.splitAgentResponseMode,
    maxAgentsPerScreen: deps.maxAgentsPerScreen,
    loadSessionHistoryOutline: async (sessionId, agentIds) => {
      return getSessionHistoryOutline(deps.client, sessionId, agentIds, 4)
    },
    setDeferredRoomNotices,
    setAgentPaneEntries: (agentId, nextEntries) => {
      deps.setAgentPaneEntries((current: any) => ({
        ...current,
        [agentId]: nextEntries,
      }))
    },
    setAgentPanePreview: deps.setAgentPanePreview,
    replaceTranscriptEntries: (entries, agentId) => {
      deps.onPrimeAttachedHistory?.(entries)
      replaceTranscriptEntries(entries, agentId)
    },
    setNextHistoryCursor: deps.setNextHistoryCursor,
  })
  const primeAttachedSessionBinding = attachedSessionPrimeController.prime

  const bootstrapDefaultsController = createWaitingRoomBootstrapDefaultsController({
    state: deps.startState,
    ownershipRevision: deps.waitingRoomLaunchOwnershipRevision ?? (() => 0),
    isAttached: deps.isAttached,
    apply: (state) => deps.applyWaitingRoomBootstrapDefaults?.(state),
    savedPreferences: (providerId) => deps.preferencesState?.()?.providers?.[providerId],
    useConfiguredModel: deps.bootstrap.options.model === "default",
    useConfiguredEffort: !deps.bootstrap.options.effort.trim(),
  })
  const deferredBootstrapController = createDeferredBootstrapController({
    getDeferred: () => deps.bootstrap.deferred,
    applyWaitingRoomDefaults: bootstrapDefaultsController.apply,
    reconcileLaunchState: () => {
      if (!deps.isAttached()) deps.reconcileLaunchState?.()
    },
    currentAttachmentSessionId: () => deps.attachmentState()?.session_id ?? null,
    currentAttachmentId: () => deps.attachmentState()?.id ?? null,
    ...(deps.promptHistoryEntries ? { currentPromptHistoryEntries: deps.promptHistoryEntries } : {}),
    ...(deps.promptHistoryIndex ? { currentPromptHistoryIndex: deps.promptHistoryIndex } : {}),
    ...(deps.promptHistoryDraft ? { currentPromptHistoryDraft: deps.promptHistoryDraft } : {}),
    focusedAgentId: () => deps.sessionState()?.focused_agent_id ?? null,
    setProviderRun: deps.setProviderRunState,
    providerLaunchFailed: message => deps.flashFooter(message, "error"),
    currentTranscriptEntryCount: () => deps.transcriptEntryProjectionController.renderableEntries().length,
    entryCounter: deps.entryCounter,
    setProviderCatalog: deps.setProviderCatalogState,
    setProviderCommandCatalogs: deps.setProviderCommandCatalogState,
    setTerminalCommandCatalog: deps.setTerminalCommandCatalogState,
    updateSessionChrome: deps.updateSessionChrome,
    applyAttachLaunch: deps.applyAttachLaunch,
    reportAttachLaunchFailure: deps.reportAttachLaunchFailure,
    setPromptHistoryEntries: deps.setPromptHistoryEntries,
    resetPromptHistoryNavigation: () => {
      deps.setPromptHistoryIndex(null)
      deps.setPromptHistoryDraft(null)
    },
    setNextHistoryCursor: deps.setNextHistoryCursor,
    setDeferredRoomNotices,
    setAgentPaneEntries: (agentId, nextEntries) => {
      deps.setAgentPaneEntries((current: any) => ({
        ...current,
        [agentId]: nextEntries,
      }))
    },
    setAgentPanePreview: deps.setAgentPanePreview,
    setSessionHydratingState: deps.setSessionHydratingState,
    replaceTranscriptEntries: (entries, agentId) => {
      deps.onPrimeAttachedHistory?.(entries)
      replaceTranscriptEntries(entries, agentId)
    },
    prependTranscriptEntries,
    logWarning: (message, fields) => {
      deps.appLogger?.warn(message, fields)
    },
    formatError: deps.formatError,
  })

  onMount(() => {
    deferredBootstrapController.apply()
  })

  const transcriptHistoryAutoloadController = createTranscriptHistoryAutoloadController({
    scheduleTimer: deps.scheduleTimer,
    getScrollbox: deps.transcriptScrollboxRefController.current,
    isScrollRestoring: () => deps.historyScrollRestoreController.isRestoring(),
    isAttached: deps.isAttached,
    isLoadingHistory: deps.loadingHistory,
    getLastScrollTop: deps.primaryTranscriptRuntimeStore.getLastScrollTop,
    setLastScrollTop: deps.primaryTranscriptRuntimeStore.setLastScrollTop,
    hasMoreHistory: hasMoreVisibleHistory,
    loadOlderHistory: loadOlderVisibleHistory,
  })

  return {
    hydrateComposer: deferredBootstrapController.hydrateComposer,
    hydratePromptInputHistory: deferredBootstrapController.hydratePromptInputHistory,
    mountTranscriptEntry,
    reconcileMountedTranscript,
    updateTranscriptEntry,
    rebuildTranscript,
    flushDeferredRebuild: primaryTranscriptRenderController.flushDeferredRebuild,
    replaceTranscriptEntries,
    prependTranscriptEntries,
    setDeferredRoomNotices,
    primeAttachedSessionBinding,
    bumpHistoryLoadGeneration: () => undefined,
    transcriptHistoryAutoloadController,
  }
}
