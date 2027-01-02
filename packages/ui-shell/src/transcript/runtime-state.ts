// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import type { AgentTaskStatus } from "@chariox/tool-display/agent-task-status"
import type {
  AgentExtensionGrant,
  RemoteExtensionManifestSyncStatus,
} from "@chariox/kernel-transport/kernel-requests"
import type {
  ProviderCatalog,
  ProviderAccountProfile,
  ProviderCatalogStatus,
} from "@chariox/kernel-transport/runtime-types"
import type {
  RuntimeMetaagentEventCounts,
} from "@chariox/kernel-transport/runtime-types"
import type {
  TerminalCompletedTurnAction,
} from "../terminal-agent-activity.js"
import type {
  TerminalPromptAttachmentView,
} from "./prompt-attachment-state.js"
import type {
  TerminalCommandCatalog,
} from "./terminal-command-catalog.js"

type FreeformMode = "build" | "plan"
type FreeformPermission = "yolo" | "required"
export type TerminalAgentStatus = "WORKING" | "IDLE" | "READY" | "ERROR"
export type TerminalAgentTone = "working" | "idle" | "ready" | "error"
export type FreeformAgentDisplayStatus = TerminalAgentStatus | "DONE" | "WAITING" | "BLOCKED"
export type FreeformAgentDisplayTone = TerminalAgentTone | "done"

export type FreeformAgent = {
  readonly id: string
  readonly agentRef: string
  readonly alias: string
  readonly provider: string
  readonly account?: string
  readonly model: string
  readonly variant: string
  readonly mode: FreeformMode
  readonly permission: FreeformPermission
  readonly role?: "regular" | "meta" | string | null
  readonly metaMode?: TerminalAgentMetaModeState | null
  readonly status: FreeformAgentDisplayStatus
  readonly tone: FreeformAgentDisplayTone
  readonly substitutes: readonly FreeformAgentSubstitute[]
  /** Kernels below protocol 397 only: the substitute the kernel keeps running for this agent. */
  readonly legacyActiveSubstituteIndex?: number | null
  readonly lines: readonly FreeformTranscriptLine[]
  readonly hasPriorWork?: boolean
  readonly taskStatus?: AgentTaskStatus | null
  readonly runtimeBadges?: readonly FreeformAgentRuntimeBadge[]
  readonly sliceControls?: FreeformAgentSliceControls | null
  readonly metaagentTask?: TerminalMetaagentTaskState | null
}

export type FreeformAgentRuntimeBadge = {
  readonly label: string
  readonly tone: "neutral" | "warn" | "unknown"
  readonly connectionStatus?: "connected" | "disconnected"
  readonly title?: string
  readonly href?: string
}

export type FreeformAgentSliceControls = {
  readonly sliceRef: string
  readonly label: string
  readonly status: string
  readonly canSave: boolean
  readonly canStart: boolean
}

type FreeformAgentSubstitute = {
  readonly provider: string
  readonly accountProfileId?: string | null
  readonly model: string
  readonly variant: string
  readonly kernelId: string | null
  readonly worktreeId: string | null
}

export type FreeformTranscriptRole = "user" | "agent" | "reasoning" | "tool" | "status" | "error"
export type FreeformTranscriptLine = readonly [FreeformTranscriptRole, string]
export type TerminalOutputRole = Exclude<FreeformTranscriptRole, "agent"> | "assistant" | "compaction"

export type TerminalOutputEntry = {
  readonly key: string
  readonly role: TerminalOutputRole
  readonly noticeKind?: "status" | "error" | "internal"
  readonly noticeReason?: "agent_deadline_reached" | "steer_unconfirmed" | "prompt_unconfirmed" | "inbox_deferred" | "sudo_inbox_deferred"
  readonly agentId: string | null
  turnId?: string
  turnTracking?: "none"
  createdAtMs?: number
  text: string
  sourceText?: string
  source?: "external_provider_observed" | string | null
  promptOrigin?: string | null
  promptRole?: "steering"
  promptAuthor?: string
  promptId?: string | null
  providerRunId?: string | null
  sourceAttachmentId?: string | null
  externalProvider?: string | null
  externalProviderSessionId?: string | null
  externalProviderTurnId?: string | null
  observedAtMs?: number | null
  externalObservation?: TerminalExternalObservation | null
  sourceEntryIds?: Set<string>
  outputIdentity?: string
  historyTurnSummary?: boolean
  hydratedHistoryBlobIds?: Set<string>
  attachments?: readonly TerminalPromptAttachmentView[]
  historyBlob?: TerminalHistoryBlobState
}

export type TerminalExternalObservation = {
  readonly settles_active_prompt: boolean
  readonly passive_telemetry: boolean
}

export type TerminalQueuedPrompt = {
  readonly pendingAction?: "steer" | "cancel" | null
  readonly id: string
  readonly pendingPromptId?: string | null
  readonly sourceAttachmentId: string
  readonly targetAgentId: string | null
  readonly prompt: string
  readonly promptOrigin: string | null
  readonly workflowRunId?: string | null
  readonly workflowNodeRunId?: string | null
  readonly externalProvider?: string | null
  readonly externalProviderSessionId?: string | null
  readonly externalProviderTurnId?: string | null
  readonly createdAtMs?: number | null
  readonly status: string
  readonly attachmentCount: number
  readonly steerDisabled: boolean
  readonly canSteer: boolean
  readonly canCancel: boolean
  readonly steerDisabledReason: string | null
  readonly cancelDisabledReason: string | null
}

type TerminalHistoryBlobState = {
  readonly blobId: string
  readonly blobIds?: readonly string[]
  readonly agentId: string
  readonly title: string
  readonly summary: string
  /** Tool kind icon and call id from the blob's preview (protocol ≥508). */
  readonly icon?: string
  readonly callId?: string
  /** Past-tense title for a call still running when its turn ended. */
  readonly endedTitle?: string
  readonly kind: string
  readonly totalChars: number
  loaded: boolean
  loading: boolean
  reconcilingLiveEntries?: boolean
  error: string | null
}

export type TerminalUserPromptDuplicate = {
  readonly key: string
  readonly entry: TerminalOutputEntry
}

export type TerminalTurnState = {
  readonly id: string
  readonly agentId: string
  startedAtMs: number
  lastEntryAtMs: number
  completedAtMs?: number
  kernelObservedActive: boolean
  kernelSettled?: boolean
  kernelSettlementStatus?: "completed" | "cancelled" | "failed"
  historyObserved?: boolean
  kernelPromptId?: string
  kernelProviderRunId?: string
  kernelSourceAttachmentId?: string | null
  kernelPromptOrigin?: string
  kernelExternalProvider?: string
  kernelExternalProviderSessionId?: string
  kernelExternalProviderTurnId?: string
  undoAccepted?: boolean
  expanded: boolean
}

export type TerminalAgentState = Omit<FreeformAgent, "lines" | "status" | "tone"> & {
  readonly status: TerminalAgentStatus
  readonly tone: TerminalAgentTone
  readonly done?: boolean
  readonly entries: Map<string, TerminalOutputEntry>
  readonly ownerUserId?: string | null
  readonly worktreeId?: string | null
  readonly extensionGrants?: readonly AgentExtensionGrant[]
  readonly mcpGrants: readonly string[]
  readonly remoteExecution?: Record<string, unknown> | null
  readonly remoteExtensionManifestSync?: RemoteExtensionManifestSyncStatus | null
  readonly externalProviderImport?: TerminalExternalProviderImportMetadata | null
  readonly metaagentEventCounts?: RuntimeMetaagentEventCounts | null
  readonly metaagentTask?: TerminalMetaagentTaskState | null
  readonly lastCompletedTurn?: TerminalCompletedTurnAction | null
  readonly activePromptCount?: number
  readonly activePromptCountExplicit?: boolean
  readonly queuedPromptCount?: number
}

type TerminalExternalProviderImportMetadata = {
  readonly external_provider: string
  readonly external_provider_session_id: string
  readonly external_provider_session_provider_id: string
}

type TerminalMetaagentTaskState = {
  readonly taskId: string
  readonly metaagentId: string
  readonly status: string
  readonly taskMarkdown: string
  readonly planMarkdown: string
  readonly blockedReason: string
  readonly completionSummary: string
  readonly createdAtMs: number | null
  readonly updatedAtMs: number | null
}

type TerminalAgentMetaModeState = {
  readonly taskId: string | null
  readonly activatedAtMs: number | null
  readonly baselineExecutionModeOverride: "build" | "plan" | string | null
  readonly baselinePermissionLevelOverride: "required" | "yolo" | string | null
}

export type TerminalRuntimeInteractionChoice = {
  readonly id: string
  readonly label: string
  readonly reply?: string
  readonly style?: "primary" | "secondary" | "danger" | null
  /** Protocol 392: a critical approval; answering needs the Chariox passkey. */
  readonly requiresPasskey?: true
}

export type TerminalRuntimeInteraction = {
  readonly requester?: import("@chariox/terminal-domain").KernelAccessRequester
  readonly providerLogin?: import("@chariox/kernel-transport/provider-login-projection").RuntimeProviderLogin | null
  readonly id: string
  readonly agentId: string | null
  readonly kernelOperationId?: string
  readonly kind: "choice" | "permission"
  readonly level: "info" | "warning" | "critical"
  readonly title: string | null
  readonly message: string
  readonly choices: readonly TerminalRuntimeInteractionChoice[]
  readonly customChoice: TerminalRuntimeInteractionCustomChoice | null
  readonly timeoutSec: number | null
  readonly defaultOnTimeout: string | null
  readonly requestedAtMs: number
}

export type TerminalRuntimeInteractionCustomChoice = {
  readonly id: string
  readonly label: string
  readonly placeholder: string | null
  readonly minLength: number | null
  readonly maxLength: number | null
  readonly inputKind: "text" | "secret"
}

type PendingTerminalAgentFrame = {
  readonly id: string
  readonly index: number
  readonly createdAtMs: number
}

export type TerminalAgentHistoryState = {
  loading: boolean
  showInitialLoading: boolean
  loadingOlder: boolean
  loadingOlderVisibleUntilMs: number
  error: string | null
  bootstrapped: boolean
  nextCursor: { readonly before_sequence: number } | null
  hasMore: boolean
  loadedTurnKeys: Set<string>
}

export function createTerminalAgentHistoryState(
  overrides: Partial<Omit<TerminalAgentHistoryState, "loadedTurnKeys">> & {
    readonly loadedTurnKeys?: Set<string>
  } = {},
): TerminalAgentHistoryState {
  return {
    loading: false,
    showInitialLoading: false,
    loadingOlder: false,
    loadingOlderVisibleUntilMs: 0,
    error: null,
    bootstrapped: false,
    nextCursor: null,
    hasMore: false,
    loadedTurnKeys: new Set(),
    ...overrides,
  }
}

export type TerminalEmptyPaneState = "new-session-first-prompt" | "history-loading" | "kernel-offline"

/** A session focus this client chose, held against the kernel's older reports. */
type PendingLocalFocus = {
  readonly agentId: string
  readonly expiresAtMs: number
  /** The kernel's focus as last reported, before or during the hold. */
  kernelAgentId: string | null
  /** A report naming another agent arrived during the hold. */
  deferred: boolean
}

export type TerminalRuntimeState = {
  roomWorkflows?: import("@chariox/kernel-transport/room-workflows").RoomWorkflowInventory | null
  roomWorkflowsFresh?: boolean
  live: boolean
  sessionId: string | null
  sessionAlias: string | null
  sessionTerminalCount: number
  sessionOwnerUserId: string | null
  homeKernelId: string | null
  homeMachineId: string | null
  workspaceId: string | null
  worktreeId: string | null
  workspaceLiveSyncMode: "managed" | "tracked" | "unrestricted" | null
  /** The kernel's focus agent for this session, set by any client. */
  sessionFocusedAgentId: string | null
  /** A focus this client chose that the kernel has not reported back yet. */
  pendingLocalFocus: PendingLocalFocus | null
  agentOrder: string[]
  agents: Map<string, TerminalAgentState>
  pendingAgentFrames: Map<string, PendingTerminalAgentFrame>
  historyByAgentId: Map<string, TerminalAgentHistoryState>
  dirtyAgentIds: Set<string>
  dirtyEntryKeysByAgentId: Map<string, Set<string>>
  dirtyAgentMarkedAtMsByAgentId: Map<string, number>
  expandedEntryKeys: Set<string>
  activeInteractionsByAgentId: Map<string, TerminalRuntimeInteraction>
  activeKernelInteractionsById: Map<string, TerminalRuntimeInteraction>
  pendingQueuedPromptActions: Map<string, "steer" | "cancel">
  queuedPromptsByAgentId: Map<string, readonly TerminalQueuedPrompt[]>
  queuedPromptRevisionByAgentId: Map<string, number>
  optimisticQueuedPromptCancellationsByAgentId: Map<string, Map<string, number>>
  interactionChoiceSelection: Map<string, number>
  interactionCustomReplies: Map<string, string>
  interactionErrors: Map<string, string>
  interactionResponseInFlight: Set<string>
  interactionAcknowledgedAt: Map<string, number>
  turns: Map<string, TerminalTurnState>
  optimisticPromptStartedAtMsByAgentId: Map<string, number>
  lastAgentActivityRevision: number
  renderFrame: number
  layoutDirty: boolean
  lastSessionProjectionFingerprint: string | null
  collaborationAgentCounts: TerminalCollaborationAgentCounts | null
  providerRun: Record<string, unknown> | null
  providerRunUsageByAgentId: Map<string, Record<string, unknown>>
  composerProviderAccounts?: readonly ProviderAccountProfile[]
  providerCatalog: ProviderCatalog | null
  providerCatalogStatus: ProviderCatalogStatus
  terminalCommandCatalog: TerminalCommandCatalog | null
  focusedAgentWorking: boolean
  stopInFlight: boolean
  emptyPaneState: TerminalEmptyPaneState
}

type TerminalCollaborationAgentCounts = {
  readonly ownedAgentCount: number
  readonly otherUserAgentCount: number
  readonly totalAgentCount: number
  readonly collaboratorCount: number
}

export function createTerminalRuntimeState(): TerminalRuntimeState {
  return {
    live: false,
    sessionId: null,
    sessionAlias: null,
    sessionTerminalCount: 0,
    sessionOwnerUserId: null,
    homeKernelId: null,
    homeMachineId: null,
    workspaceId: null,
    worktreeId: null,
    workspaceLiveSyncMode: null,
    sessionFocusedAgentId: null,
    pendingLocalFocus: null,
    agentOrder: [],
    agents: new Map(),
    pendingAgentFrames: new Map(),
    historyByAgentId: new Map(),
    dirtyAgentIds: new Set(),
    dirtyEntryKeysByAgentId: new Map(),
    dirtyAgentMarkedAtMsByAgentId: new Map(),
    expandedEntryKeys: new Set(),
    activeInteractionsByAgentId: new Map(),
    activeKernelInteractionsById: new Map(),
    pendingQueuedPromptActions: new Map(),
    queuedPromptsByAgentId: new Map(),
    queuedPromptRevisionByAgentId: new Map(),
    optimisticQueuedPromptCancellationsByAgentId: new Map(),
    interactionChoiceSelection: new Map(),
    interactionCustomReplies: new Map(),
    interactionErrors: new Map(),
    interactionResponseInFlight: new Set(),
    interactionAcknowledgedAt: new Map(),
    turns: new Map(),
    optimisticPromptStartedAtMsByAgentId: new Map(),
    lastAgentActivityRevision: 0,
    renderFrame: 0,
    layoutDirty: true,
    lastSessionProjectionFingerprint: null,
    collaborationAgentCounts: null,
    providerRun: null,
    providerRunUsageByAgentId: new Map(),
    providerCatalog: null,
    providerCatalogStatus: "idle",
    terminalCommandCatalog: null,
    focusedAgentWorking: false,
    stopInFlight: false,
    emptyPaneState: "history-loading",
  }
}

type TerminalRuntimeSessionResetResult = {
  readonly canceledRenderFrame: number | null
}

type TerminalDirtyAgentMarkResult = {
  readonly alreadyDirty: boolean
  readonly markedAtMs: number
}

type TerminalDirtyPaneFlushState = {
  readonly frameAgentIds: readonly string[]
  readonly deferredAgentIds: readonly string[]
  readonly dirtyEntryKeysByAgentId: Map<string, Set<string>>
  readonly dirtyAgentMarkedAtMsByAgentId: Map<string, number>
}

export function resetTerminalRuntimeSessionState(state: TerminalRuntimeState): TerminalRuntimeSessionResetResult {
  const canceledRenderFrame = state.renderFrame || null
  state.live = false
  state.sessionId = null
  state.sessionAlias = null
  state.sessionTerminalCount = 0
  state.sessionOwnerUserId = null
  state.roomWorkflows = null
  state.roomWorkflowsFresh = true
  state.homeKernelId = null
  state.homeMachineId = null
  state.workspaceId = null
  state.worktreeId = null
  state.workspaceLiveSyncMode = null
  state.sessionFocusedAgentId = null
  state.pendingLocalFocus = null
  state.agentOrder = []
  state.agents.clear()
  state.pendingAgentFrames.clear()
  state.historyByAgentId.clear()
  state.dirtyAgentIds.clear()
  state.dirtyEntryKeysByAgentId.clear()
  state.dirtyAgentMarkedAtMsByAgentId.clear()
  state.expandedEntryKeys.clear()
  state.activeInteractionsByAgentId.clear()
  state.activeKernelInteractionsById.clear()
  state.pendingQueuedPromptActions.clear()
  state.queuedPromptsByAgentId.clear()
  state.queuedPromptRevisionByAgentId.clear()
  state.optimisticQueuedPromptCancellationsByAgentId.clear()
  state.interactionChoiceSelection.clear()
  state.interactionCustomReplies.clear()
  state.interactionErrors.clear()
  state.interactionResponseInFlight.clear()
  state.interactionAcknowledgedAt.clear()
  state.turns.clear()
  state.optimisticPromptStartedAtMsByAgentId.clear()
  state.lastAgentActivityRevision = 0
  state.renderFrame = 0
  state.layoutDirty = true
  state.lastSessionProjectionFingerprint = null
  state.collaborationAgentCounts = null
  state.providerRun = null
  state.providerRunUsageByAgentId.clear()
  state.focusedAgentWorking = false
  state.stopInFlight = false
  state.emptyPaneState = "history-loading"
  return { canceledRenderFrame }
}

export function markTerminalRuntimePromptActivity(state: Pick<TerminalRuntimeState, "emptyPaneState">): void {
  setTerminalEmptyPaneState(state, "history-loading")
}


export function markTerminalRuntimeLiveState(state: Pick<TerminalRuntimeState, "live">): boolean {
  const changed = !state.live
  state.live = true
  return changed
}

export function setTerminalEmptyPaneState(
  state: Pick<TerminalRuntimeState, "emptyPaneState">,
  emptyPaneState: TerminalEmptyPaneState,
): boolean {
  const changed = state.emptyPaneState !== emptyPaneState
  state.emptyPaneState = emptyPaneState
  return changed
}

export function setTerminalProviderRunState(
  state: Pick<TerminalRuntimeState, "providerRun" | "providerRunUsageByAgentId">,
  providerRun: Record<string, unknown> | null,
): boolean {
  const changed = state.providerRun !== providerRun
  state.providerRun = providerRun
  const agentId = providerRunAgentId(providerRun)
  if (providerRun && agentId && providerRunHasUsage(providerRun)) {
    state.providerRunUsageByAgentId.set(agentId, providerRun)
  }
  return changed
}

function providerRunAgentId(providerRun: Record<string, unknown> | null): string | null {
  return stringField(providerRun, "agent_instance_id") ?? stringField(providerRun, "agent_id")
}

function providerRunHasUsage(providerRun: Record<string, unknown>): boolean {
  const usage = providerRun.usage
  return Boolean(usage && typeof usage === "object" && !Array.isArray(usage))
}

function stringField(record: Record<string, unknown> | null, field: string): string | null {
  const value = record?.[field]
  const trimmed = typeof value === "string" ? value.trim() : ""
  return trimmed ? trimmed : null
}

export function setTerminalProviderCatalogState(
  state: Pick<TerminalRuntimeState, "providerCatalog" | "providerCatalogStatus">,
  providerCatalog: ProviderCatalog | null,
  providerCatalogStatus: ProviderCatalogStatus,
): boolean {
  const changed = state.providerCatalog !== providerCatalog || state.providerCatalogStatus !== providerCatalogStatus
  state.providerCatalog = providerCatalog
  state.providerCatalogStatus = providerCatalogStatus
  return changed
}

export function setTerminalCommandCatalogState(
  state: Pick<TerminalRuntimeState, "terminalCommandCatalog">,
  terminalCommandCatalog: TerminalCommandCatalog | null,
): boolean {
  const changed = state.terminalCommandCatalog !== terminalCommandCatalog
  state.terminalCommandCatalog = terminalCommandCatalog
  return changed
}

export function setTerminalStopInFlightState(
  state: Pick<TerminalRuntimeState, "stopInFlight">,
  stopInFlight: boolean,
): boolean {
  const changed = state.stopInFlight !== stopInFlight
  state.stopInFlight = stopInFlight
  return changed
}

export function setTerminalWorkspaceLiveSyncModeState(
  state: Pick<TerminalRuntimeState, "workspaceLiveSyncMode">,
  workspaceLiveSyncMode: TerminalRuntimeState["workspaceLiveSyncMode"],
): boolean {
  const changed = state.workspaceLiveSyncMode !== workspaceLiveSyncMode
  state.workspaceLiveSyncMode = workspaceLiveSyncMode
  return changed
}

export function replaceTerminalQueuedPromptsForAgentState(
  state: Pick<TerminalRuntimeState, "queuedPromptsByAgentId">,
  agentId: string,
  prompts: readonly TerminalQueuedPrompt[],
): boolean {
  if (!prompts.length) {
    return state.queuedPromptsByAgentId.delete(agentId)
  }
  const changed = state.queuedPromptsByAgentId.get(agentId) !== prompts
  state.queuedPromptsByAgentId.set(agentId, prompts)
  return changed
}


export function markTerminalLayoutDirtyState(state: Pick<TerminalRuntimeState, "layoutDirty">): boolean {
  const changed = !state.layoutDirty
  state.layoutDirty = true
  return changed
}

export function clearTerminalLayoutDirtyState(state: Pick<TerminalRuntimeState, "layoutDirty">): boolean {
  const changed = state.layoutDirty
  state.layoutDirty = false
  return changed
}

export function setTerminalRenderFrameState(
  state: Pick<TerminalRuntimeState, "renderFrame">,
  renderFrame: number,
): boolean {
  const changed = state.renderFrame !== renderFrame
  state.renderFrame = renderFrame
  return changed
}

export function clearTerminalRenderFrameState(state: Pick<TerminalRuntimeState, "renderFrame">): number {
  const renderFrame = state.renderFrame
  state.renderFrame = 0
  return renderFrame
}

export function setTerminalLastAgentActivityRevisionState(
  state: Pick<TerminalRuntimeState, "lastAgentActivityRevision">,
  lastAgentActivityRevision: number,
): boolean {
  const changed = state.lastAgentActivityRevision !== lastAgentActivityRevision
  state.lastAgentActivityRevision = lastAgentActivityRevision
  return changed
}

export function markTerminalAgentDirtyState(
  state: Pick<TerminalRuntimeState, "dirtyAgentIds" | "dirtyAgentMarkedAtMsByAgentId">,
  agentId: string,
  nowMs: number,
): TerminalDirtyAgentMarkResult {
  const alreadyDirty = state.dirtyAgentIds.has(agentId)
  state.dirtyAgentIds.add(agentId)
  if (!state.dirtyAgentMarkedAtMsByAgentId.has(agentId)) {
    state.dirtyAgentMarkedAtMsByAgentId.set(agentId, nowMs)
  }
  return {
    alreadyDirty,
    markedAtMs: state.dirtyAgentMarkedAtMsByAgentId.get(agentId) ?? nowMs,
  }
}

export function markTerminalEntryDirtyState(
  state: Pick<
    TerminalRuntimeState,
    "dirtyAgentIds" | "dirtyAgentMarkedAtMsByAgentId" | "dirtyEntryKeysByAgentId"
  >,
  agentId: string,
  entryKey: string,
  nowMs: number,
): TerminalDirtyAgentMarkResult {
  let keys = state.dirtyEntryKeysByAgentId.get(agentId)
  if (!keys) {
    keys = new Set()
    state.dirtyEntryKeysByAgentId.set(agentId, keys)
  }
  keys.add(entryKey)
  return markTerminalAgentDirtyState(state, agentId, nowMs)
}

export function clearTerminalAgentDirtyState(
  state: Pick<
    TerminalRuntimeState,
    "dirtyAgentIds" | "dirtyAgentMarkedAtMsByAgentId" | "dirtyEntryKeysByAgentId"
  >,
  agentId: string,
): boolean {
  const agentChanged = state.dirtyAgentIds.delete(agentId)
  const entriesChanged = state.dirtyEntryKeysByAgentId.delete(agentId)
  const markedAtChanged = state.dirtyAgentMarkedAtMsByAgentId.delete(agentId)
  return agentChanged || entriesChanged || markedAtChanged
}

export function claimTerminalDirtyPaneFlushState(
  state: Pick<
    TerminalRuntimeState,
    "dirtyAgentIds" | "dirtyAgentMarkedAtMsByAgentId" | "dirtyEntryKeysByAgentId"
  >,
  maxFrameAgents: number,
  shouldPrioritizeAgent: (agentId: string) => boolean = () => false,
): TerminalDirtyPaneFlushState {
  const dirtyAgentIds = prioritizeDirtyAgentIds([...state.dirtyAgentIds], shouldPrioritizeAgent)
  state.dirtyAgentIds.clear()
  const dirtyEntryKeysByAgentId = state.dirtyEntryKeysByAgentId
  state.dirtyEntryKeysByAgentId = new Map()
  const dirtyAgentMarkedAtMsByAgentId = state.dirtyAgentMarkedAtMsByAgentId
  state.dirtyAgentMarkedAtMsByAgentId = new Map()
  const frameAgentIds = dirtyAgentIds.slice(0, maxFrameAgents)
  const deferredAgentIds = dirtyAgentIds.slice(maxFrameAgents)
  for (const agentId of deferredAgentIds) {
    state.dirtyAgentIds.add(agentId)
    const entryKeys = dirtyEntryKeysByAgentId.get(agentId)
    if (entryKeys) {
      state.dirtyEntryKeysByAgentId.set(agentId, entryKeys)
    }
    const markedAtMs = dirtyAgentMarkedAtMsByAgentId.get(agentId)
    if (markedAtMs !== undefined) {
      state.dirtyAgentMarkedAtMsByAgentId.set(agentId, markedAtMs)
    }
  }
  return {
    frameAgentIds,
    deferredAgentIds,
    dirtyEntryKeysByAgentId,
    dirtyAgentMarkedAtMsByAgentId,
  }
}

function prioritizeDirtyAgentIds(
  agentIds: readonly string[],
  shouldPrioritizeAgent: (agentId: string) => boolean,
): string[] {
  const prioritized: string[] = []
  const deferred: string[] = []
  for (const agentId of agentIds) {
    if (shouldPrioritizeAgent(agentId)) {
      prioritized.push(agentId)
    } else {
      deferred.push(agentId)
    }
  }
  return [...prioritized, ...deferred]
}

export function setTerminalEntryExpandedState(
  state: Pick<TerminalRuntimeState, "expandedEntryKeys">,
  entryKey: string,
  expanded: boolean,
): boolean {
  const wasExpanded = state.expandedEntryKeys.has(entryKey)
  if (expanded) {
    state.expandedEntryKeys.add(entryKey)
  } else {
    state.expandedEntryKeys.delete(entryKey)
  }
  return wasExpanded !== expanded
}

export function replaceTerminalExpandedEntryState(
  state: Pick<TerminalRuntimeState, "expandedEntryKeys">,
  removedEntryKey: string,
  insertedEntryKeys: Iterable<string>,
): number {
  state.expandedEntryKeys.delete(removedEntryKey)
  let inserted = 0
  for (const entryKey of insertedEntryKeys) {
    state.expandedEntryKeys.add(entryKey)
    inserted += 1
  }
  return inserted
}
