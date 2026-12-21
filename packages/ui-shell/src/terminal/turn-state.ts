// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import { terminalOutputEntriesForAgentTurnRender } from "./output-entry-state.js"
import {
  terminalAgentActivityIsBusy,
  type TerminalAgentActivity,
} from "../terminal-agent-activity.js"
import {
  kernelAgentActivityHasTurnWork,
} from "./kernel-agent-activity.js"
import {
  terminalAgentHasActiveTurnWork,
} from "./focused-agent-working.js"
import type {
  TerminalOutputEntry,
  TerminalAgentStatus,
  TerminalRuntimeState,
  TerminalTurnState,
} from "./runtime-state.js"
import {
  externalProviderObservedCompletionAtMs,
  externalProviderObservedExactIdentityConflicts,
  externalProviderObservedExactIdentityMatches,
  externalProviderObservedStatusSettlesActivePrompt,
  isExternalProviderObservedSource,
} from "./external-provider-observation.js"
import {
  isTerminalHistoryId,
} from "./terminal-history-identity.js"
import {
  CHARIOX_PROMPT_ORIGIN,
  terminalPromptOriginIsExternal,
} from "./prompt-origin.js"
import {
  assignExternalProviderTurnIdentity,
  assignKernelPromptId,
  assignKernelPromptOrigin,
  assignKernelProviderRunId,
  assignKernelSourceAttachmentId,
  bindTerminalTurnKernelIdentityFromEntry,
  entryHasExternalTurnIdentity,
  normalizedKernelPromptOrigin,
  settlementHasKernelIdentity,
  terminalTurnHasNoKernelIdentity,
  terminalTurnMatchesExternalProviderSession,
  terminalTurnMatchesHistory,
  terminalTurnPromptOriginIsExternal,
} from "./turn-kernel-identity.js"

export type TerminalTurnLifecycleEffects = {
  nowMs: () => number
  createTurnId: (agentId: string, startedAtMs: number) => string
  onStarted?: (agentId: string, turn: TerminalTurnState) => void
  onCompleted?: (agentId: string, turn: TerminalTurnState) => void
}

function activeTerminalTurnForAgent(
  state: TerminalRuntimeState,
  agentId: string,
): TerminalTurnState | null {
  return latestIncompleteTerminalTurnForAgent(state, agentId)
}

export function workingActiveTerminalTurnForAgent(
  state: TerminalRuntimeState,
  agentId: string,
): TerminalTurnState | null {
  return terminalAgentHasActiveTurnWork(state.agents.get(agentId))
    ? activeTerminalTurnForAgent(state, agentId)
    : null
}

export function hasWorkingActiveTerminalTurns(
  state: TerminalRuntimeState,
): boolean {
  return state.agentOrder.some((agentId) => workingActiveTerminalTurnForAgent(state, agentId) !== null)
}

export function latestTerminalTurnForAgent(
  state: TerminalRuntimeState,
  agentId: string,
): TerminalTurnState | null {
  return latestTurnMatching(state, (turn) => turn.agentId === agentId)
}

export function terminalTurnIsCompleted(
  turn: TerminalTurnState,
): turn is TerminalTurnState & { readonly completedAtMs: number } {
  return turn.completedAtMs !== undefined
}

// The last row of a turn its agent is still working on: a thought there is
// "Thinking…" (and shimmers); once anything follows, or the turn ends, it is
// a finished "Thought".
export function terminalEntryIsLiveTurnTail(state: TerminalRuntimeState, entry: TerminalOutputEntry): boolean {
  if (!entry.agentId || !hasTerminalTurnId(entry.turnId)) {
    return false
  }
  const agent = state.agents.get(entry.agentId)
  return terminalLiveTurnTailKey(state, entry.agentId, agent ? terminalOutputEntriesForAgentTurnRender(agent, state.turns) : []) === entry.key
}

function terminalLiveTurnTailKey(state: TerminalRuntimeState, agentId: string, orderedEntries: readonly TerminalOutputEntry[]): string | null {
  const turn = workingActiveTerminalTurnForAgent(state, agentId)
  if (!turn) return null
  for (let index = orderedEntries.length - 1; index >= 0; index -= 1) {
    const candidate = orderedEntries[index]!
    if (candidate.turnId === turn.id && candidate.role !== "user") return candidate.key
  }
  return null
}

export function terminalTurnExpandedForDisplay(turn: TerminalTurnState): boolean {
  return !terminalTurnIsCompleted(turn) || turn.expanded
}

export function terminalTurnCompletionSortValue(turn: TerminalTurnState): number {
  return Math.max(turn.completedAtMs ?? 0, turn.lastEntryAtMs, turn.startedAtMs)
}

export function hasTerminalTurnId(turnId: string | null | undefined): turnId is string {
  return turnId !== undefined && turnId !== null
}

export function mergedTerminalTurnsForAgent(
  agentId: string,
  ...turnSources: readonly (ReadonlyMap<string, TerminalTurnState> | null | undefined)[]
): Map<string, TerminalTurnState> {
  const turns = new Map<string, TerminalTurnState>()
  for (const source of turnSources) {
    for (const [turnId, turn] of source ?? []) {
      if (turn.agentId === agentId) {
        turns.set(turnId, turn)
      }
    }
  }
  return turns
}

export function resolveTerminalTurnId(
  state: TerminalRuntimeState,
  agentId: string,
  entry: TerminalOutputEntry,
  effects: TerminalTurnLifecycleEffects,
): string | undefined {
  if (entry.turnTracking === "none") {
    return undefined
  }
  if (hasTerminalTurnId(entry.turnId)) {
    return entry.turnId
  }
  if (entry.role === "user") {
    const activeTurn = latestIncompleteTerminalTurnForAgent(state, agentId)
    if (activeTurn) {
      return activeTurn.id
    }
    return startTerminalTurn(state, agentId, entry.createdAtMs ?? effects.nowMs(), effects).id
  }
  return latestIncompleteTerminalTurnForAgent(state, agentId)?.id
}

export function resolveTerminalTurnIdByEntryIdentity(
  state: TerminalRuntimeState,
  agentId: string,
  entry: TerminalOutputEntry,
  effects: TerminalTurnLifecycleEffects,
): string | undefined {
  if (entry.turnTracking === "none") {
    return undefined
  }
  if (hasTerminalTurnId(entry.turnId)) {
    return entry.turnId
  }
  if (entry.role === "user" && entry.promptRole === "steering") {
    return latestIncompleteTerminalTurnForAgent(state, agentId)?.id
      ?? startTerminalTurn(state, agentId, entry.createdAtMs ?? effects.nowMs(), effects).id
  }
  if (!entry.promptId && !entry.providerRunId && !entryHasExternalTurnIdentity(entry)) {
    return resolveTerminalTurnId(state, agentId, entry, effects)
  }
  const activeTurn = latestIncompleteTerminalTurnForAgent(state, agentId)
  const steeringTurn = terminalSteeringTurnForObservedEntry(state, entry)
  if (steeringTurn) {
    return steeringTurn.id
  }
  const matchingTurn = latestTurnMatching(state, (turn) => (
    turn.agentId === agentId
    && terminalTurnMatchesHistory(turn, "", {
      promptId: entry.promptId,
      providerRunId: entry.providerRunId,
      sourceAttachmentId: entry.sourceAttachmentId,
      externalProvider: entry.externalProvider,
      externalProviderSessionId: entry.externalProviderSessionId,
      externalProviderTurnId: entry.externalProviderTurnId,
    })
  ))
  if (
    activeTurn
    && matchingTurn
    && providerOutputShouldPreferActiveTurn(activeTurn, matchingTurn, entry)
  ) {
    bindTerminalTurnKernelIdentityFromEntry(activeTurn, entry)
    return activeTurn.id
  }
  if (matchingTurn) {
    bindTerminalTurnKernelIdentityFromEntry(matchingTurn, entry)
    return matchingTurn.id
  }

  if (activeTurn && providerOutputMayBelongToActiveTurn(activeTurn, entry)) {
    bindTerminalTurnKernelIdentityFromEntry(activeTurn, entry)
    return activeTurn.id
  }

  if (
    activeTurn
    && externalProviderObservedStatusSettlesActivePrompt(entry)
    && terminalTurnMatchesExternalProviderSession(activeTurn, entry)
  ) {
    bindTerminalTurnKernelIdentityFromEntry(
      activeTurn,
      settlementEntryIdentityForActiveTurn(activeTurn, entry),
    )
    return activeTurn.id
  }

  if (activeTurn && terminalTurnHasNoKernelIdentity(activeTurn)) {
    bindTerminalTurnKernelIdentityFromEntry(activeTurn, entry)
    return activeTurn.id
  }

  if (activeTurn && terminalTurnMatchesHistory(activeTurn, "", {
    promptId: entry.promptId,
    providerRunId: entry.providerRunId,
    sourceAttachmentId: entry.sourceAttachmentId,
    externalProvider: entry.externalProvider,
    externalProviderSessionId: entry.externalProviderSessionId,
    externalProviderTurnId: entry.externalProviderTurnId,
  })) {
    bindTerminalTurnKernelIdentityFromEntry(activeTurn, entry)
    return activeTurn.id
  }

  const turn = startTerminalTurn(state, agentId, entry.createdAtMs ?? effects.nowMs(), effects)
  bindTerminalTurnKernelIdentityFromEntry(turn, entry)
  return turn.id
}

function providerOutputShouldPreferActiveTurn(
  activeTurn: TerminalTurnState,
  matchingTurn: TerminalTurnState,
  entry: TerminalOutputEntry,
): boolean {
  if (
    activeTurn === matchingTurn
    || !terminalTurnIsCompleted(matchingTurn)
  ) {
    return false
  }
  return providerOutputMayBelongToActiveTurn(activeTurn, entry)
}

function providerOutputMayBelongToActiveTurn(
  activeTurn: TerminalTurnState,
  entry: TerminalOutputEntry,
): boolean {
  if (entry.promptId || entryHasExternalTurnIdentity(entry)) {
    return false
  }
  if (
    entry.sourceAttachmentId
    && activeTurn.kernelSourceAttachmentId
    && entry.sourceAttachmentId !== activeTurn.kernelSourceAttachmentId
  ) {
    return false
  }
  if (
    entry.providerRunId
    && activeTurn.kernelProviderRunId
    && !terminalTurnMatchesHistory(activeTurn, "", { providerRunId: entry.providerRunId })
  ) {
    return false
  }
  return true
}

export function startTerminalTurn(
  state: TerminalRuntimeState,
  agentId: string,
  startedAtMs: number,
  effects: TerminalTurnLifecycleEffects,
): TerminalTurnState {
  const turn: TerminalTurnState = {
    id: effects.createTurnId(agentId, startedAtMs),
    agentId,
    startedAtMs,
    lastEntryAtMs: startedAtMs,
    kernelObservedActive: false,
    expanded: true,
  }
  state.turns.set(turn.id, turn)
  effects.onStarted?.(agentId, turn)
  return turn
}

export function completeTerminalTurn(
  state: TerminalRuntimeState,
  agentId: string,
  completedAtMs: number,
  effects: Pick<TerminalTurnLifecycleEffects, "onCompleted"> = {},
): void {
  const turn = latestIncompleteTerminalTurnForAgent(state, agentId)
  if (!turn) {
    return
  }
  markTerminalTurnCompleted(turn, completedAtMs)
  effects.onCompleted?.(agentId, turn)
}

export function latestIncompleteTerminalTurnForAgent(
  state: TerminalRuntimeState,
  agentId: string,
): TerminalTurnState | null {
  return latestTurnMatching(
    state,
    (turn) => turn.agentId === agentId && turn.completedAtMs === undefined,
  )
}

export function noteTerminalTurnEntryAt(
  state: TerminalRuntimeState,
  turnId: string,
  createdAtMs: number,
): void {
  const turn = state.turns.get(turnId)
  if (!turn) {
    return
  }
  const authoritativeCompletedAtMs = turn.completedAtMs !== undefined
    && (turn.kernelSettled === true || turn.historyObserved === true)
    ? turn.completedAtMs
    : undefined
  const boundedEntryAtMs = authoritativeCompletedAtMs === undefined
    ? createdAtMs
    : Math.min(createdAtMs, authoritativeCompletedAtMs)
  turn.lastEntryAtMs = Math.max(turn.lastEntryAtMs, boundedEntryAtMs)
  if (turn.completedAtMs !== undefined) {
    turn.completedAtMs = Math.max(turn.completedAtMs, boundedEntryAtMs)
  }
}

export function observeActiveTerminalTurnKernelIdentity(
  state: TerminalRuntimeState,
  agentId: string,
  options: {
    readonly promptId?: string | null
    readonly providerRunId?: string | null
    readonly sourceAttachmentId?: string | null
    readonly promptOrigin?: string | null
    readonly externalProvider?: string | null
    readonly externalProviderSessionId?: string | null
    readonly externalProviderTurnId?: string | null
  } = {},
): TerminalTurnState | null {
  const turn = activeTerminalTurnForAgent(state, agentId)
  if (!turn) {
    return null
  }
  turn.kernelObservedActive = true
  assignKernelPromptId(turn, options)
  assignKernelProviderRunId(turn, options)
  assignKernelSourceAttachmentId(turn, options)
  assignKernelPromptOrigin(turn, options)
  assignExternalProviderTurnIdentity(turn, options)
  return turn
}

export function deleteTerminalTurnsForAgent(
  state: Pick<TerminalRuntimeState, "turns">,
  agentId: string,
): void {
  for (const [turnId, turn] of state.turns) {
    if (turn.agentId === agentId) {
      state.turns.delete(turnId)
    }
  }
}

export function upsertCompletedTerminalHistoryTurn(
  state: TerminalRuntimeState,
  agentId: string,
  turnId: string,
  startedAtMs: number,
  options: {
    readonly promptId?: string | null
    readonly providerRunId?: string | null
    readonly sourceAttachmentId?: string | null
    readonly promptOrigin?: string | null
    readonly externalProvider?: string | null
    readonly externalProviderSessionId?: string | null
    readonly externalProviderTurnId?: string | null
    readonly lastEntryAtMs?: number | null
    readonly completedAtMs?: number | null
    readonly active?: boolean
    readonly settlementStatus?: "completed" | "cancelled" | "failed"
  } = {},
): TerminalTurnState {
  const lastEntryAtMs = options.lastEntryAtMs ?? startedAtMs
  const completedAtMs = options.completedAtMs ?? lastEntryAtMs
  const matchingActiveTurn = latestIncompleteTerminalTurnForAgent(state, agentId)
  // A hydrated outline turn id is already the kernel's durable boundary. Only
  // reconcile a fresh live/optimistic turn by its secondary identities; do not
  // collapse separate persisted turns merely because they reused an attachment
  // source or provider run.
  const activeTurnMatchesHistory = matchingActiveTurn && !matchingActiveTurn.historyObserved
    ? terminalTurnMatchesHistory(matchingActiveTurn, turnId, options)
    : false
  const hasKernelCompletion = options.completedAtMs !== undefined && options.completedAtMs !== null
  const matchingIdentifiedTurn = latestTurnMatching(state, (candidate) => (
    candidate.agentId === agentId
    && candidate.id !== turnId
    && !candidate.historyObserved
    && terminalTurnMatchesCanonicalHistoryIdentity(candidate, options)
  ))
  const matchingCanonicalTurn = matchingIdentifiedTurn
    ?? (activeTurnMatchesHistory ? matchingActiveTurn : null)
  const existing = state.turns.get(turnId) ?? (matchingCanonicalTurn
    ? replaceTerminalTurnId(state, matchingCanonicalTurn, turnId)
    : null)
  const existingMatchesCanonicalHistory = existing
    ? terminalTurnMatchesCanonicalHistoryIdentity(existing, options)
    : false
  const sharedActivityKeepsCanonicalTurnActive = Boolean(
    existing
    && existing.completedAtMs !== undefined
    && existing.kernelObservedActive
    && existing.kernelSettled !== true
    && existingMatchesCanonicalHistory
    && !terminalTurnPromptOriginIsExternal(existing)
    && terminalAgentHasActiveTurnWork(state.agents.get(agentId))
    && latestTerminalTurnForAgent(state, agentId) === existing
  )
  const preservesExternalObservedLifecycle = Boolean(
    existing
    && existing.completedAtMs === undefined
    && (
      terminalTurnPromptOriginIsExternal(existing)
      || terminalPromptOriginIsExternal(normalizedKernelPromptOrigin(options))
    ),
  )
  const shouldRemainActive = sharedActivityKeepsCanonicalTurnActive || Boolean(
    existing?.completedAtMs === undefined
      && (
        options.active === true
        || preservesExternalObservedLifecycle
        || (
          terminalAgentHasActiveTurnWork(state.agents.get(agentId))
          && (
            activeTurnMatchesHistory
            || (
              existingMatchesCanonicalHistory
              && latestIncompleteTerminalTurnForAgent(state, agentId) === existing
            )
          )
        )
        || (!hasKernelCompletion && activeTurnMatchesHistory)
      )
  )
  if (existing) {
    const wasCompleted = existing.completedAtMs !== undefined
    const wasExpanded = existing.expanded
    const historyStartConflictsWithExisting = existing.startedAtMs !== startedAtMs
    applyAuthoritativeTerminalTurnStartedAt(existing, startedAtMs)
    existing.historyObserved = true
    existing.lastEntryAtMs = Math.max(existing.lastEntryAtMs, lastEntryAtMs)
    assignKernelPromptId(existing, options)
    assignKernelProviderRunId(existing, options)
    assignKernelSourceAttachmentId(existing, options)
    assignKernelPromptOrigin(existing, options)
    assignExternalProviderTurnIdentity(existing, options)
    if (options.settlementStatus) {
      existing.kernelSettlementStatus = options.settlementStatus
    }
    if (shouldRemainActive) {
      markTerminalTurnActive(existing, { kernelObserved: true })
    } else {
      const authoritativeCompletedAtMs = wasCompleted && (
        !hasKernelCompletion
        || (existing.kernelSettled === true && !historyStartConflictsWithExisting)
      )
        ? existing.completedAtMs ?? completedAtMs
        : completedAtMs
      markTerminalTurnCompleted(existing, authoritativeCompletedAtMs)
      if (wasCompleted && wasExpanded) {
        existing.expanded = true
      }
    }
    foldExternalObservedCopiesIntoCharioxTurn(state, agentId, existing)
    return existing
  }
  const turn: TerminalTurnState = {
    id: turnId,
    agentId,
    startedAtMs,
    lastEntryAtMs,
    ...(shouldRemainActive ? {} : { completedAtMs }),
    kernelObservedActive: shouldRemainActive,
    historyObserved: true,
    ...(options.settlementStatus
      ? { kernelSettlementStatus: options.settlementStatus }
      : {}),
    kernelPromptId: options.promptId ?? undefined,
    kernelProviderRunId: options.providerRunId ?? undefined,
    ...(options.sourceAttachmentId !== undefined ? { kernelSourceAttachmentId: options.sourceAttachmentId } : {}),
    kernelPromptOrigin: normalizedKernelPromptOrigin(options) ?? undefined,
    kernelExternalProvider: options.externalProvider ?? undefined,
    kernelExternalProviderSessionId: options.externalProviderSessionId ?? undefined,
    kernelExternalProviderTurnId: options.externalProviderTurnId ?? undefined,
    expanded: shouldRemainActive,
  }
  state.turns.set(turn.id, turn)
  foldExternalObservedCopiesIntoCharioxTurn(state, agentId, turn)
  return turn
}

function foldExternalObservedCopiesIntoCharioxTurn(
  state: TerminalRuntimeState,
  agentId: string,
  ownedTurn: TerminalTurnState,
): void {
  if (
    !ownedTurn.kernelPromptId
    || ownedTurn.kernelPromptOrigin !== CHARIOX_PROMPT_ORIGIN
  ) {
    return
  }
  const agent = state.agents.get(agentId)
  const ownedPrompt = [...(agent?.entries.values() ?? [])].find((entry) => (
    entry.turnId === ownedTurn.id
    && entry.role === "user"
    && entry.promptRole !== "steering"
  ))
  if (!agent || !ownedPrompt) {
    return
  }
  const ownedPromptText = ownedPrompt.text.trim()
  if (!ownedPromptText) {
    return
  }
  for (const observedTurn of [...state.turns.values()]) {
    if (
      observedTurn === ownedTurn
      || observedTurn.agentId !== agentId
      || !terminalTurnPromptOriginIsExternal(observedTurn)
      || Math.abs(observedTurn.startedAtMs - ownedTurn.startedAtMs) > 30_000
    ) {
      continue
    }
    const observedPrompt = [...agent.entries.values()].find((entry) => (
      entry.turnId === observedTurn.id
      && entry.role === "user"
      && entry.promptRole !== "steering"
    ))
    if (!observedPrompt || observedPrompt.text.trim() !== ownedPromptText) {
      continue
    }
    ownedTurn.kernelExternalProvider = undefined
    ownedTurn.kernelExternalProviderSessionId = undefined
    ownedTurn.kernelExternalProviderTurnId = undefined
    for (const entry of agent.entries.values()) {
      if (entry.turnId === ownedTurn.id) {
        applyCharioxTurnOwnershipToEntry(entry, ownedTurn)
      }
    }
    for (const [key, entry] of agent.entries) {
      if (entry.turnId !== observedTurn.id) {
        continue
      }
      if (entry.role === "user") {
        agent.entries.delete(key)
        continue
      }
      applyCharioxTurnOwnershipToEntry(entry, ownedTurn)
    }
    state.turns.delete(observedTurn.id)
  }
}

function applyCharioxTurnOwnershipToEntry(
  entry: TerminalOutputEntry,
  ownedTurn: TerminalTurnState,
): void {
  entry.turnId = ownedTurn.id
  entry.promptId = ownedTurn.kernelPromptId
  entry.promptOrigin = ownedTurn.kernelPromptOrigin
  entry.sourceAttachmentId = ownedTurn.kernelSourceAttachmentId
  entry.source = undefined
  entry.externalProvider = undefined
  entry.externalProviderSessionId = undefined
  entry.externalProviderTurnId = undefined
  entry.observedAtMs = undefined
  entry.externalObservation = undefined
}

function terminalTurnMatchesCanonicalHistoryIdentity(
  turn: TerminalTurnState,
  options: {
    readonly promptId?: string | null
    readonly providerRunId?: string | null
    readonly sourceAttachmentId?: string | null
    readonly promptOrigin?: string | null
    readonly externalProvider?: string | null
    readonly externalProviderSessionId?: string | null
    readonly externalProviderTurnId?: string | null
  },
): boolean {
  const promptMatches = Boolean(options.promptId && turn.kernelPromptId === options.promptId)
  if (promptMatches) {
    const sourceAttachmentConflicts = Boolean(
      options.sourceAttachmentId
      && turn.kernelSourceAttachmentId
      && turn.kernelSourceAttachmentId !== options.sourceAttachmentId,
    )
    return !sourceAttachmentConflicts
      && !externalProviderObservedExactIdentityConflicts({
        externalProvider: turn.kernelExternalProvider,
        externalProviderSessionId: turn.kernelExternalProviderSessionId,
        externalProviderTurnId: turn.kernelExternalProviderTurnId,
      }, options)
  }
  if (!terminalTurnMatchesHistory(turn, turn.id, options)) {
    return false
  }
  const sourceAttachmentMatches = Boolean(
    options.sourceAttachmentId
    && turn.kernelSourceAttachmentId === options.sourceAttachmentId,
  )
  const exactExternalIdentityMatches = externalProviderObservedExactIdentityMatches({
    externalProvider: turn.kernelExternalProvider,
    externalProviderSessionId: turn.kernelExternalProviderSessionId,
    externalProviderTurnId: turn.kernelExternalProviderTurnId,
  }, options)
  return sourceAttachmentMatches || exactExternalIdentityMatches
}

export function settleTerminalTurnForAgent(
  state: TerminalRuntimeState,
  agentId: string,
  completedAtMs: number,
  effects: Pick<TerminalTurnLifecycleEffects, "onCompleted"> & Partial<Pick<TerminalTurnLifecycleEffects, "createTurnId">> = {},
  options: {
    readonly turnId?: string | null
    readonly promptId?: string | null
    readonly providerRunId?: string | null
    readonly sourceAttachmentId?: string | null
    readonly promptOrigin?: string | null
    readonly externalProvider?: string | null
    readonly externalProviderSessionId?: string | null
    readonly externalProviderTurnId?: string | null
    readonly allowUnidentifiedActiveTurn?: boolean
    readonly createIfMissing?: boolean
    readonly startedAtMs?: number | null
    readonly settlementStatus?: "completed" | "cancelled" | "failed"
  } = {},
): TerminalTurnState | null {
  const turn = terminalTurnForSettlement(state, agentId, completedAtMs, options)
    ?? createTerminalTurnForSettlement(state, agentId, completedAtMs, effects, options)
  if (!turn) {
    return null
  }
  const activityStartConflictsWithCanonicalHistory = Boolean(
    turn.historyObserved
    && typeof options.startedAtMs === "number"
    && Number.isFinite(options.startedAtMs)
    && options.startedAtMs !== turn.startedAtMs
  )
  const completedCanonicalHistoryTimingConflict = Boolean(
    activityStartConflictsWithCanonicalHistory
    && turn.completedAtMs !== undefined
  )
  if (!activityStartConflictsWithCanonicalHistory) {
    applyAuthoritativeTerminalTurnStartedAt(turn, options.startedAtMs)
  }
  if (!completedCanonicalHistoryTimingConflict) {
    markTerminalTurnCompleted(turn, completedAtMs)
    turn.kernelSettled = true
  }
  assignKernelPromptId(turn, options)
  assignKernelProviderRunId(turn, options)
  assignKernelSourceAttachmentId(turn, options)
  assignKernelPromptOrigin(turn, options)
  assignExternalProviderTurnIdentity(turn, options)
  if (options.settlementStatus) {
    turn.kernelSettlementStatus = options.settlementStatus
  }
  turn.kernelObservedActive = true
  attachTerminalEntriesToSettledTurn(state, agentId, turn, options)
  effects.onCompleted?.(agentId, turn)
  return turn
}

export function settleExternalObservedTurnFromEntry(
  state: TerminalRuntimeState,
  entry: TerminalOutputEntry,
  nowMs: () => number,
): string | null {
  if (!externalProviderObservedStatusSettlesActivePrompt(entry)) {
    return null
  }
  if (terminalSteeringTurnForObservedEntry(state, entry)) {
    return null
  }
  const agentId = entry.agentId
  if (!agentId) {
    return null
  }
  const completedAtMs = externalProviderObservedCompletionAtMs(entry, nowMs)
  const activeTurnBeforeSettlement = latestIncompleteTerminalTurnForAgent(state, agentId)
  const settlementOptions = activeTurnBeforeSettlement
    && terminalTurnMatchesExternalProviderSession(activeTurnBeforeSettlement, entry)
    ? settlementOptionsForActiveExternalTurn(activeTurnBeforeSettlement, entry)
    : {
        turnId: entry.turnId,
        promptId: entry.promptId,
        providerRunId: entry.providerRunId,
        promptOrigin: entry.promptOrigin,
        externalProvider: entry.externalProvider,
        externalProviderSessionId: entry.externalProviderSessionId,
        externalProviderTurnId: entry.externalProviderTurnId,
      }
  const settledTurn = settleTerminalTurnForAgent(state, agentId, completedAtMs, {}, {
    ...settlementOptions,
  })
  if (!settledTurn) {
    return null
  }
  if (activeTurnBeforeSettlement && settledTurn.id !== activeTurnBeforeSettlement.id) {
    return null
  }
  return agentId
}

function terminalSteeringTurnForObservedEntry(
  state: TerminalRuntimeState,
  entry: TerminalOutputEntry,
): TerminalTurnState | null {
  const agentId = entry.agentId
  if (
    !agentId
    || !isExternalProviderObservedSource(entry.source)
    || !externalProviderObservedExactIdentityMatches(entry, entry)
  ) {
    return null
  }
  const agent = state.agents.get(agentId)
  if (!agent) {
    return null
  }
  for (const steeringEntry of agent.entries.values()) {
    if (
      steeringEntry.role !== "user"
      || steeringEntry.promptRole !== "steering"
      || !hasTerminalTurnId(steeringEntry.turnId)
      || !externalProviderObservedExactIdentityMatches(steeringEntry, entry)
    ) {
      continue
    }
    const turn = state.turns.get(steeringEntry.turnId)
    if (turn?.kernelObservedActive === true) {
      return turn
    }
  }
  return null
}

function settlementEntryIdentityForActiveTurn(
  activeTurn: TerminalTurnState,
  entry: TerminalOutputEntry,
): TerminalOutputEntry {
  if (externalProviderObservedExactIdentityMatches({
    externalProvider: activeTurn.kernelExternalProvider,
    externalProviderSessionId: activeTurn.kernelExternalProviderSessionId,
    externalProviderTurnId: activeTurn.kernelExternalProviderTurnId,
  }, entry)) {
    return entry
  }
  return {
    ...entry,
    promptId: activeTurn.kernelPromptId ?? entry.promptId,
    promptOrigin: activeTurn.kernelPromptOrigin ?? entry.promptOrigin,
    externalProvider: activeTurn.kernelExternalProvider ?? entry.externalProvider,
    externalProviderSessionId: activeTurn.kernelExternalProviderSessionId ?? entry.externalProviderSessionId,
    externalProviderTurnId: activeTurn.kernelExternalProviderTurnId,
  }
}

function settlementOptionsForActiveExternalTurn(
  activeTurn: TerminalTurnState,
  entry: TerminalOutputEntry,
): {
  readonly turnId?: string | null
  readonly promptId?: string | null
  readonly providerRunId?: string | null
  readonly sourceAttachmentId?: string | null
  readonly promptOrigin?: string | null
  readonly externalProvider?: string | null
  readonly externalProviderSessionId?: string | null
  readonly externalProviderTurnId?: string | null
} {
  return {
    turnId: activeTurn.id,
    promptId: activeTurn.kernelPromptId ?? entry.promptId,
    providerRunId: activeTurn.kernelProviderRunId ?? entry.providerRunId,
    sourceAttachmentId: activeTurn.kernelSourceAttachmentId,
    promptOrigin: activeTurn.kernelPromptOrigin ?? entry.promptOrigin,
    externalProvider: activeTurn.kernelExternalProvider ?? entry.externalProvider,
    externalProviderSessionId: activeTurn.kernelExternalProviderSessionId ?? entry.externalProviderSessionId,
    externalProviderTurnId: activeTurn.kernelExternalProviderTurnId,
  }
}

export function bindTerminalTurnToKernelActivity(
  state: TerminalRuntimeState,
  agentId: string,
  activity: TerminalAgentActivity,
  effects?: TerminalTurnLifecycleEffects,
): void {
  if (!kernelAgentActivityHasTurnWork(activity)) {
    return
  }
  if (terminalAgentActivityIsStaleSettledTurnReplay(state, agentId, activity)) {
    return
  }
  if (effects) {
    completeStaleTerminalTurnsBeforeKernelActivity(state, agentId, activity, effects)
  }
  const selectedTurn = latestIncompleteTurnMatchingKernelActivity(state, agentId, activity)
    ?? activeTerminalTurnForAgent(state, agentId)
    ?? latestReopenableCompletedTurnForKernelActivity(state, agentId, activity)
    ?? (effects ? startTerminalTurn(state, agentId, activity.activeTurnStartedAtMs ?? effects.nowMs(), effects) : null)
  if (!selectedTurn) {
    return
  }
  const turn = coalesceCanonicalTerminalTurnForKernelActivity(state, agentId, selectedTurn, activity)
  applyAuthoritativeTerminalTurnStartedAt(turn, activity.activeTurnStartedAtMs)
  if (effects) {
    completeStaleTerminalTurnsBeforeActiveTurn(state, agentId, turn, activity.activeTurnStartedAtMs ?? turn.startedAtMs, effects)
  }
  if (
    turn.completedAtMs !== undefined
    && !isTerminalHistoryId(turn.id)
    && (!turn.kernelObservedActive
      || (Boolean(activity.activeTurnPromptId) && turn.kernelPromptId === activity.activeTurnPromptId)
      || (Boolean(activity.activeTurnProviderRunId) && turn.kernelProviderRunId === activity.activeTurnProviderRunId)
      || terminalTurnMatchesKernelActivity(turn, activity))
  ) {
    markTerminalTurnActive(turn)
  }
  if (turn.completedAtMs !== undefined) {
    return
  }
  markTerminalTurnActive(turn, {
    kernelObserved: true,
    promptId: activity.activeTurnPromptId,
    providerRunId: activity.activeTurnProviderRunId,
    sourceAttachmentId: activity.activeTurnSourceAttachmentId,
    promptOrigin: activity.activeTurnPromptOrigin,
    externalProvider: activity.activeTurnExternalProvider,
    externalProviderSessionId: activity.activeTurnExternalProviderSessionId,
    externalProviderTurnId: activity.activeTurnExternalProviderTurnId,
  })
}

export function reopenTerminalTurnForSteeringActivity(
  state: TerminalRuntimeState,
  agentId: string,
  activity: TerminalAgentActivity,
): TerminalTurnState | null {
  if (!kernelAgentActivityHasTurnWork(activity) || !terminalAgentActivityHasKernelTurnIdentity(activity)) {
    return null
  }
  if (terminalAgentActivityIsStaleSettledTurnReplay(state, agentId, activity)) {
    return null
  }
  const selectedTurn = latestTurnMatching(state, (candidate) => (
    candidate.agentId === agentId
    && terminalTurnMatchesKernelActivity(candidate, activity)
  ))
  if (!selectedTurn) {
    return null
  }
  const turn = coalesceCanonicalTerminalTurnForKernelActivity(state, agentId, selectedTurn, activity)
  const completedTurn = activity.lastCompletedTurn
  if (completedTurn && terminalTurnMatchesHistory(turn, completedTurn.turnId, {
    promptId: completedTurn.promptId,
    providerRunId: completedTurn.providerRunId,
    sourceAttachmentId: completedTurn.sourceAttachmentId,
    promptOrigin: completedTurn.promptOrigin,
    externalProvider: completedTurn.externalProvider,
    externalProviderSessionId: completedTurn.externalProviderSessionId,
    externalProviderTurnId: completedTurn.externalProviderTurnId,
  })) {
    return null
  }
  markTerminalTurnActive(turn, {
    kernelObserved: true,
    promptId: activity.activeTurnPromptId,
    providerRunId: activity.activeTurnProviderRunId,
    sourceAttachmentId: activity.activeTurnSourceAttachmentId,
    promptOrigin: activity.activeTurnPromptOrigin,
    externalProvider: activity.activeTurnExternalProvider,
    externalProviderSessionId: activity.activeTurnExternalProviderSessionId,
    externalProviderTurnId: activity.activeTurnExternalProviderTurnId,
  })
  return turn
}

function terminalAgentActivityIsStaleSettledTurnReplay(
  state: TerminalRuntimeState,
  agentId: string,
  activity: TerminalAgentActivity,
): boolean {
  if (!kernelAgentActivityHasTurnWork(activity)) {
    return false
  }
  return latestTurnMatching(state, (turn) => {
    if (
      turn.agentId !== agentId
      || turn.completedAtMs === undefined
      || turn.kernelSettled !== true
      || !terminalTurnMatchesKernelActivity(turn, activity)
    ) {
      return false
    }
    const completedTurn = activity.lastCompletedTurn
    return !completedTurn || terminalTurnMatchesHistory(turn, completedTurn.turnId, {
      promptId: completedTurn.promptId,
      providerRunId: completedTurn.providerRunId,
      sourceAttachmentId: completedTurn.sourceAttachmentId,
      promptOrigin: completedTurn.promptOrigin,
      externalProvider: completedTurn.externalProvider,
      externalProviderSessionId: completedTurn.externalProviderSessionId,
      externalProviderTurnId: completedTurn.externalProviderTurnId,
    })
  }) !== null
}

function coalesceCanonicalTerminalTurnForKernelActivity(
  state: TerminalRuntimeState,
  agentId: string,
  selectedTurn: TerminalTurnState,
  activity: TerminalAgentActivity,
): TerminalTurnState {
  const promptId = activity.activeTurnPromptId
  if (!promptId) {
    return selectedTurn
  }
  const canonicalTurn = state.turns.get(promptId)
  if (!canonicalTurn || canonicalTurn.agentId !== agentId || canonicalTurn === selectedTurn) {
    return selectedTurn
  }
  if (selectedTurn.kernelPromptId && selectedTurn.kernelPromptId !== promptId) {
    return selectedTurn
  }
  mergeTerminalTurnCopyIntoCanonical(state, canonicalTurn, selectedTurn, activity)
  for (const candidate of [...state.turns.values()]) {
    if (
      candidate !== canonicalTurn
      && candidate.agentId === agentId
      && candidate.kernelPromptId === promptId
    ) {
      mergeTerminalTurnCopyIntoCanonical(state, canonicalTurn, candidate, activity)
    }
  }
  dedupeCanonicalTerminalTurnOutputEntries(state, canonicalTurn)
  return canonicalTurn
}

function mergeTerminalTurnCopyIntoCanonical(
  state: TerminalRuntimeState,
  canonicalTurn: TerminalTurnState,
  duplicateTurn: TerminalTurnState,
  activity: TerminalAgentActivity,
): void {
  canonicalTurn.startedAtMs = activity.activeTurnStartedAtMs
    ?? Math.min(canonicalTurn.startedAtMs, duplicateTurn.startedAtMs)
  canonicalTurn.lastEntryAtMs = Math.max(canonicalTurn.lastEntryAtMs, duplicateTurn.lastEntryAtMs)
  canonicalTurn.kernelObservedActive ||= duplicateTurn.kernelObservedActive
  canonicalTurn.historyObserved ||= duplicateTurn.historyObserved
  canonicalTurn.undoAccepted ||= duplicateTurn.undoAccepted
  canonicalTurn.expanded ||= duplicateTurn.expanded
  canonicalTurn.kernelPromptId ??= duplicateTurn.kernelPromptId
  canonicalTurn.kernelProviderRunId ??= duplicateTurn.kernelProviderRunId
  canonicalTurn.kernelSourceAttachmentId ??= duplicateTurn.kernelSourceAttachmentId
  canonicalTurn.kernelPromptOrigin ??= duplicateTurn.kernelPromptOrigin
  canonicalTurn.kernelExternalProvider ??= duplicateTurn.kernelExternalProvider
  canonicalTurn.kernelExternalProviderSessionId ??= duplicateTurn.kernelExternalProviderSessionId
  canonicalTurn.kernelExternalProviderTurnId ??= duplicateTurn.kernelExternalProviderTurnId
  const agent = state.agents.get(canonicalTurn.agentId)
  for (const entry of agent?.entries.values() ?? []) {
    if (entry.turnId !== duplicateTurn.id) {
      continue
    }
    entry.turnId = canonicalTurn.id
    entry.promptId ??= activity.activeTurnPromptId
    entry.promptOrigin ??= activity.activeTurnPromptOrigin
    entry.sourceAttachmentId ??= activity.activeTurnSourceAttachmentId
  }
  state.turns.delete(duplicateTurn.id)
}

function dedupeCanonicalTerminalTurnOutputEntries(
  state: TerminalRuntimeState,
  canonicalTurn: TerminalTurnState,
): void {
  const agent = state.agents.get(canonicalTurn.agentId)
  if (!agent) {
    return
  }
  const byIdentity = new Map<string, [string, TerminalOutputEntry]>()
  for (const [key, entry] of [...agent.entries]) {
    if (entry.turnId !== canonicalTurn.id || !entry.outputIdentity) {
      continue
    }
    const identity = `${entry.role}:${entry.outputIdentity}`
    const existing = byIdentity.get(identity)
    if (!existing) {
      byIdentity.set(identity, [key, entry])
      continue
    }
    const [existingKey, existingEntry] = existing
    if (!terminalOutputTextsRepresentSameContent(existingEntry.text, entry.text)) {
      continue
    }
    const keepIncoming = terminalOutputEntryHasLiveSource(entry)
      && !terminalOutputEntryHasLiveSource(existingEntry)
    const survivorKey = keepIncoming ? key : existingKey
    const survivor = keepIncoming ? entry : existingEntry
    const duplicateKey = keepIncoming ? existingKey : key
    const duplicate = keepIncoming ? existingEntry : entry
    survivor.sourceEntryIds ??= new Set()
    for (const sourceEntryId of duplicate.sourceEntryIds ?? []) {
      survivor.sourceEntryIds.add(sourceEntryId)
    }
    if (duplicate.text.length > survivor.text.length) {
      survivor.text = duplicate.text
    }
    survivor.createdAtMs ??= duplicate.createdAtMs
    survivor.promptId ??= duplicate.promptId
    survivor.promptOrigin ??= duplicate.promptOrigin
    survivor.providerRunId ??= duplicate.providerRunId
    survivor.sourceAttachmentId ??= duplicate.sourceAttachmentId
    survivor.attachments ??= duplicate.attachments
    survivor.historyBlob ??= duplicate.historyBlob
    agent.entries.delete(duplicateKey)
    byIdentity.set(identity, [survivorKey, survivor])
  }
}

function terminalOutputTextsRepresentSameContent(left: string, right: string): boolean {
  const normalizedLeft = left.trim()
  const normalizedRight = right.trim()
  return normalizedLeft === normalizedRight
    || normalizedLeft.includes(normalizedRight)
    || normalizedRight.includes(normalizedLeft)
}

function terminalOutputEntryHasLiveSource(entry: TerminalOutputEntry): boolean {
  return [...(entry.sourceEntryIds ?? [])].some((sourceEntryId) => !isTerminalHistoryId(sourceEntryId))
}

function completeStaleTerminalTurnsBeforeKernelActivity(
  state: TerminalRuntimeState,
  agentId: string,
  activity: TerminalAgentActivity,
  effects: TerminalTurnLifecycleEffects,
): void {
  if (!terminalAgentActivityHasKernelTurnIdentity(activity)) {
    return
  }
  const matchingTurn = latestIncompleteTurnMatchingKernelActivity(state, agentId, activity)
  const latestIncompleteTurn = latestIncompleteTerminalTurnForAgent(state, agentId)
  for (const turn of state.turns.values()) {
    if (
      turn.agentId !== agentId
      || turn.completedAtMs !== undefined
      || turn === matchingTurn
    ) {
      continue
    }
    if (terminalTurnHasNoKernelIdentity(turn) && !matchingTurn) {
      continue
    }
    if (terminalTurnMatchesKernelActivity(turn, activity)) {
      continue
    }
    if (terminalTurnPromptOriginIsExternal(turn) && (matchingTurn || turn !== latestIncompleteTurn)) {
      continue
    }
    markTerminalTurnCompleted(
      turn,
      activity.activeTurnStartedAtMs ?? effects.nowMs(),
    )
    effects.onCompleted?.(agentId, turn)
  }
}

function completeStaleTerminalTurnsBeforeActiveTurn(
  state: TerminalRuntimeState,
  agentId: string,
  activeTurn: TerminalTurnState,
  completedAtMs: number,
  effects: TerminalTurnLifecycleEffects,
): void {
  for (const turn of state.turns.values()) {
    if (
      turn.agentId !== agentId
      || turn === activeTurn
      || turn.completedAtMs !== undefined
      || compareTerminalTurnRecency(turn, activeTurn) >= 0
    ) {
      continue
    }
    if (terminalTurnPromptOriginIsExternal(turn)) {
      continue
    }
    markTerminalTurnCompleted(turn, Math.max(turn.lastEntryAtMs, completedAtMs))
    effects.onCompleted?.(agentId, turn)
  }
}

function latestIncompleteTurnMatchingKernelActivity(
  state: TerminalRuntimeState,
  agentId: string,
  activity: TerminalAgentActivity,
): TerminalTurnState | null {
  if (!terminalAgentActivityHasKernelTurnIdentity(activity)) {
    return null
  }
  return latestTurnMatching(state, (turn) => (
    turn.agentId === agentId
    && turn.completedAtMs === undefined
    && terminalTurnMatchesKernelActivity(turn, activity)
  ))
}

function latestReopenableCompletedTurnForKernelActivity(
  state: TerminalRuntimeState,
  agentId: string,
  activity: TerminalAgentActivity,
): TerminalTurnState | null {
  return latestTurnMatching(state, (turn) => {
    if (
      turn.agentId !== agentId
      || turn.completedAtMs === undefined
      || isTerminalHistoryId(turn.id)
    ) {
      return false
    }
    if (terminalTurnHasNoKernelIdentity(turn)) {
      if (turn.kernelObservedActive || turn.historyObserved) {
        return false
      }
      if (!terminalAgentActivityHasKernelTurnIdentity(activity)) {
        return true
      }
      const activeStartedAtMs = activity.activeTurnStartedAtMs
      return typeof activeStartedAtMs === "number"
        && Number.isFinite(activeStartedAtMs)
        && Math.abs(activeStartedAtMs - turn.startedAtMs) <= 30_000
        && activeStartedAtMs <= turn.completedAtMs
    }
    return terminalTurnMatchesKernelActivity(turn, activity)
  })
}

function terminalTurnMatchesKernelActivity(
  turn: TerminalTurnState,
  activity: TerminalAgentActivity,
): boolean {
  return terminalTurnMatchesHistory(turn, "", {
    promptId: activity.activeTurnPromptId,
    providerRunId: activity.activeTurnProviderRunId,
    sourceAttachmentId: activity.activeTurnSourceAttachmentId,
    externalProvider: activity.activeTurnExternalProvider,
    externalProviderSessionId: activity.activeTurnExternalProviderSessionId,
    externalProviderTurnId: activity.activeTurnExternalProviderTurnId,
  })
}

function terminalAgentActivityHasKernelTurnIdentity(activity: TerminalAgentActivity): boolean {
  return Boolean(
    activity.activeTurnPromptId
      || activity.activeTurnProviderRunId
      || activity.activeTurnExternalProviderSessionId
      || activity.activeTurnExternalProviderTurnId,
  )
}

export function reconcileTerminalTurnWithKernelActivity(
  state: TerminalRuntimeState,
  agentId: string,
  activity: TerminalAgentActivity,
  previousStatus: TerminalAgentStatus | null | undefined,
  status: TerminalAgentStatus,
  effects: TerminalTurnLifecycleEffects,
  options: { readonly previousHadActiveTurnWork?: boolean } = {},
): void {
  const previousHadActiveTurnWork = options.previousHadActiveTurnWork ?? previousStatus === "WORKING"
  if (kernelAgentActivityHasTurnWork(activity)) {
    bindTerminalTurnToKernelActivity(state, agentId, activity, effects)
    return
  }
  const activeTurnBeforeSettlement = latestIncompleteTerminalTurnForAgent(state, agentId)
  const completedTurnPredatesActiveTurn = Boolean(
    activity.lastCompletedTurn
    && activeTurnBeforeSettlement
    && activity.lastCompletedTurn.completedAtMs < activeTurnBeforeSettlement.startedAtMs
    && !terminalTurnMatchesHistory(activeTurnBeforeSettlement, activity.lastCompletedTurn.turnId, {
      promptId: activity.lastCompletedTurn.promptId,
      providerRunId: activity.lastCompletedTurn.providerRunId,
      sourceAttachmentId: activity.lastCompletedTurn.sourceAttachmentId,
      promptOrigin: activity.lastCompletedTurn.promptOrigin,
      externalProvider: activity.lastCompletedTurn.externalProvider,
      externalProviderSessionId: activity.lastCompletedTurn.externalProviderSessionId,
      externalProviderTurnId: activity.lastCompletedTurn.externalProviderTurnId,
    })
  )
  if (activity.lastCompletedTurn) {
    settleTerminalTurnForAgent(state, agentId, activity.lastCompletedTurn.completedAtMs, effects, {
      turnId: activity.lastCompletedTurn.turnId,
      promptId: activity.lastCompletedTurn.promptId,
      providerRunId: activity.lastCompletedTurn.providerRunId,
      sourceAttachmentId: activity.lastCompletedTurn.sourceAttachmentId,
      promptOrigin: activity.lastCompletedTurn.promptOrigin,
      externalProvider: activity.lastCompletedTurn.externalProvider,
      externalProviderSessionId: activity.lastCompletedTurn.externalProviderSessionId,
      externalProviderTurnId: activity.lastCompletedTurn.externalProviderTurnId,
      allowUnidentifiedActiveTurn: true,
      createIfMissing: true,
      startedAtMs: activity.lastCompletedTurn.durationMs !== null
        ? activity.lastCompletedTurn.completedAtMs - activity.lastCompletedTurn.durationMs
        : null,
      settlementStatus: activity.lastCompletedTurn.settlementStatus,
    })
  }
  if (completedTurnPredatesActiveTurn) {
    return
  }
  if (terminalAgentActivityIsBusy(activity)) {
    if (previousHadActiveTurnWork) {
      completeEligibleTerminalTurnForAgent(state, agentId, effects)
    }
    return
  }
  const activeTurn = activeTerminalTurnForAgent(state, agentId)
  if ((previousHadActiveTurnWork || activeTurn?.kernelObservedActive === true) && status !== "WORKING") {
    completeEligibleTerminalTurnForAgent(state, agentId, effects)
  }
}

function completeEligibleTerminalTurnForAgent(
  state: TerminalRuntimeState,
  agentId: string,
  effects: TerminalTurnLifecycleEffects,
): void {
  const activeTurn = activeTerminalTurnForAgent(state, agentId)
  if (!activeTurn) {
    return
  }
  if (terminalTurnPromptOriginIsExternal(activeTurn)) {
    settleTerminalTurnForAgent(state, agentId, effects.nowMs(), effects, {
      turnId: activeTurn.id,
      promptId: activeTurn.kernelPromptId,
      providerRunId: activeTurn.kernelProviderRunId,
      promptOrigin: activeTurn.kernelPromptOrigin,
      externalProvider: activeTurn.kernelExternalProvider,
      externalProviderSessionId: activeTurn.kernelExternalProviderSessionId,
      externalProviderTurnId: activeTurn.kernelExternalProviderTurnId,
    })
    return
  }
  completeTerminalTurn(state, agentId, effects.nowMs(), effects)
}

function markTerminalTurnCompleted(
  turn: TerminalTurnState,
  completedAtMs: number,
): void {
  turn.completedAtMs = completedAtMs
  turn.lastEntryAtMs = Math.max(turn.lastEntryAtMs, completedAtMs)
  turn.expanded = false
}

function applyAuthoritativeTerminalTurnStartedAt(
  turn: TerminalTurnState,
  startedAtMs: number | null | undefined,
): void {
  if (
    typeof startedAtMs !== "number"
    || !Number.isFinite(startedAtMs)
    || (turn.completedAtMs !== undefined && startedAtMs > turn.completedAtMs)
  ) {
    return
  }
  turn.startedAtMs = startedAtMs
  turn.lastEntryAtMs = Math.max(turn.lastEntryAtMs, startedAtMs)
}

function markTerminalTurnActive(
  turn: TerminalTurnState,
  options: {
    readonly kernelObserved?: boolean
    readonly promptId?: string | null
    readonly providerRunId?: string | null
    readonly sourceAttachmentId?: string | null
    readonly promptOrigin?: string | null
    readonly externalProvider?: string | null
    readonly externalProviderSessionId?: string | null
    readonly externalProviderTurnId?: string | null
  } = {},
): void {
  turn.completedAtMs = undefined
  turn.kernelSettled = false
  turn.expanded = true
  if (options.kernelObserved) {
    turn.kernelObservedActive = true
  }
  assignKernelPromptId(turn, options)
  assignKernelProviderRunId(turn, options)
  assignKernelSourceAttachmentId(turn, options)
  assignKernelPromptOrigin(turn, options)
  assignExternalProviderTurnIdentity(turn, options)
}

function terminalTurnForSettlement(
  state: TerminalRuntimeState,
  agentId: string,
  completedAtMs: number,
  options: {
    readonly turnId?: string | null
    readonly promptId?: string | null
    readonly providerRunId?: string | null
    readonly sourceAttachmentId?: string | null
    readonly promptOrigin?: string | null
    readonly externalProvider?: string | null
    readonly externalProviderSessionId?: string | null
    readonly externalProviderTurnId?: string | null
    readonly allowUnidentifiedActiveTurn?: boolean
    readonly createIfMissing?: boolean
  },
): TerminalTurnState | null {
  if (hasTerminalTurnId(options.turnId)) {
    const turn = state.turns.get(options.turnId)
    if (turn?.agentId === agentId && terminalTurnMatchesHistory(turn, options.turnId, options)) {
      return turn
    }
  }
  const active = latestIncompleteTerminalTurnForAgent(state, agentId)
  if (active && terminalTurnMatchesHistory(active, options.turnId ?? "", options)) {
    return active
  }
  if (
    active
    && options.allowUnidentifiedActiveTurn === true
    && terminalTurnHasNoKernelIdentity(active)
    && active.startedAtMs <= completedAtMs
  ) {
    return active
  }
  const latest = latestTerminalTurnForAgent(state, agentId)
  if (settlementHasKernelIdentity(options)) {
    return latest && terminalTurnMatchesHistory(latest, options.turnId ?? "", options)
      ? latest
      : null
  }
  return active ?? latest
}

function createTerminalTurnForSettlement(
  state: TerminalRuntimeState,
  agentId: string,
  completedAtMs: number,
  effects: Partial<Pick<TerminalTurnLifecycleEffects, "createTurnId">>,
  options: {
    readonly turnId?: string | null
    readonly promptId?: string | null
    readonly providerRunId?: string | null
    readonly sourceAttachmentId?: string | null
    readonly promptOrigin?: string | null
    readonly externalProvider?: string | null
    readonly externalProviderSessionId?: string | null
    readonly externalProviderTurnId?: string | null
    readonly createIfMissing?: boolean
    readonly startedAtMs?: number | null
  },
): TerminalTurnState | null {
  if (options.createIfMissing !== true || !settlementHasKernelIdentity(options)) {
    return null
  }
  const startedAtMs = Math.min(options.startedAtMs ?? completedAtMs, completedAtMs)
  const turnId = options.turnId ?? effects.createTurnId?.(agentId, startedAtMs)
  if (!hasTerminalTurnId(turnId)) {
    return null
  }
  const turn: TerminalTurnState = {
    id: turnId,
    agentId,
    startedAtMs,
    lastEntryAtMs: completedAtMs,
    completedAtMs,
    kernelObservedActive: true,
    kernelSettled: true,
    kernelPromptId: options.promptId ?? undefined,
    kernelProviderRunId: options.providerRunId ?? undefined,
    ...(options.sourceAttachmentId !== undefined ? { kernelSourceAttachmentId: options.sourceAttachmentId } : {}),
    kernelPromptOrigin: normalizedKernelPromptOrigin(options) ?? undefined,
    kernelExternalProvider: options.externalProvider ?? undefined,
    kernelExternalProviderSessionId: options.externalProviderSessionId ?? undefined,
    kernelExternalProviderTurnId: options.externalProviderTurnId ?? undefined,
    expanded: false,
  }
  state.turns.set(turn.id, turn)
  return turn
}

function attachTerminalEntriesToSettledTurn(
  state: TerminalRuntimeState,
  agentId: string,
  turn: TerminalTurnState,
  options: {
    readonly promptId?: string | null
    readonly providerRunId?: string | null
    readonly externalProvider?: string | null
    readonly externalProviderSessionId?: string | null
    readonly externalProviderTurnId?: string | null
  },
): void {
  const agent = state.agents.get(agentId)
  if (!agent) {
    return
  }
  for (const entry of agent.entries.values()) {
    if (entry.turnTracking === "none") {
      continue
    }
    if (hasTerminalTurnId(entry.turnId) && entry.turnId !== turn.id) {
      continue
    }
    if (!terminalOutputEntryMatchesSettledTurn(entry, options)) {
      continue
    }
    entry.turnId = turn.id
    const entryAtMs = entry.createdAtMs ?? turn.lastEntryAtMs
    turn.lastEntryAtMs = Math.max(turn.lastEntryAtMs, entryAtMs)
  }
}

function terminalOutputEntryMatchesSettledTurn(
  entry: TerminalOutputEntry,
  options: {
    readonly promptId?: string | null
    readonly providerRunId?: string | null
    readonly externalProvider?: string | null
    readonly externalProviderSessionId?: string | null
    readonly externalProviderTurnId?: string | null
  },
): boolean {
  if (options.promptId && entry.promptId && entry.promptId !== options.promptId) {
    return false
  }
  if (externalProviderObservedExactIdentityConflicts(entry, options)) {
    return false
  }
  const providerRunMatches = entry.providerRunId === options.providerRunId
    || entry.outputIdentity?.startsWith(`${options.providerRunId}:`) === true
  if (options.providerRunId && entry.providerRunId && !providerRunMatches) {
    return false
  }
  if (externalProviderObservedExactIdentityMatches(entry, options)) {
    return true
  }
  if (!options.providerRunId) {
    return Boolean(options.promptId && entry.promptId === options.promptId)
  }
  return providerRunMatches
}

function latestTurnMatching(
  state: TerminalRuntimeState,
  predicate: (turn: TerminalTurnState) => boolean,
): TerminalTurnState | null {
  let latest: TerminalTurnState | null = null
  for (const turn of state.turns.values()) {
    if (!predicate(turn)) {
      continue
    }
    if (!latest || compareTerminalTurnRecency(turn, latest) > 0) {
      latest = turn
    }
  }
  return latest
}

function compareTerminalTurnRecency(
  left: TerminalTurnState,
  right: TerminalTurnState,
): number {
  const startedDiff = left.startedAtMs - right.startedAtMs
  if (startedDiff !== 0) {
    return startedDiff
  }
  const lastEntryDiff = left.lastEntryAtMs - right.lastEntryAtMs
  if (lastEntryDiff !== 0) {
    return lastEntryDiff
  }
  return left.id.localeCompare(right.id)
}

function replaceTerminalTurnId(
  state: TerminalRuntimeState,
  turn: TerminalTurnState,
  nextTurnId: string,
): TerminalTurnState {
  const nextTurn: TerminalTurnState = {
    ...turn,
    id: nextTurnId,
  }
  state.turns.delete(turn.id)
  state.turns.set(nextTurnId, nextTurn)
  for (const agent of state.agents.values()) {
    for (const entry of agent.entries.values()) {
      if (entry.turnId === turn.id) {
        entry.turnId = nextTurnId
      }
    }
  }
  return nextTurn
}
