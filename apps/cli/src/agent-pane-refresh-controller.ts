import { isCompactedSessionReceipt } from "@chariox/kernel-client/runtime-session-normalization"
import { adoptLoadedLiveToolRows } from "@chariox/kernel-client/session-history-transcript"
import type {
  AgentInstance,
  RuntimeSession,
  SessionHistoryCursorState,
  SessionHistoryOutlineCursor,
  TranscriptEntry,
} from "./cli-types.js"
import {
  refreshAgentPaneState,
  shouldPreferCurrentPaneEntries,
  shouldRefreshAgentPanesForSessionChange,
} from "@chariox/kernel-client/agent-pane-state"
import {
  selectResponsePaneAgents,
  splitPaneAuxiliaryAgentIds,
} from "@chariox/kernel-client/response-pane-selection"
import { sessionFocusedAgentId } from "@chariox/kernel-client/session-runtime-transition"
import { sessionAgentHasTurnWork } from "@chariox/kernel-client/session-prompt-work"
import { formatTranscriptPreview } from "@chariox/kernel-client/session-history-preview"
import { reindexTranscriptEntries } from "@chariox/kernel-client/transcript-entry-state"
import { retainKernelProjectionNotices } from "./kernel-projection-notice-state.js"

type AgentPaneRefreshControllerDeps = {
  getCurrentAgents: () => readonly AgentInstance[]
  getFocusedAgentId: () => string | null
  getCollapsedTurnIdsByAgent: () => Record<string, number[]>
  currentAgentPaneEntries: (agentId: string) => TranscriptEntry[]
  splitAgentResponseMode: () => boolean
  maxAgentsPerScreen: () => number
  loadHistoryPage: (
    sessionId: string,
    agentId: string,
    cursor: SessionHistoryOutlineCursor | null,
  ) => Promise<{ entries: TranscriptEntry[]; nextCursor: SessionHistoryOutlineCursor | null }>
  pruneAuxiliaryAgentPanes: (session: RuntimeSession) => void
  setCollapsedTurnIdsByAgent: (collapsedTurnIdsByAgent: Record<string, number[]>) => void
  setAgentPanePreviews: (previews: Record<string, string>) => void
  setAgentPaneEntries: (entries: Record<string, TranscriptEntry[]>) => void
  setNextHistoryCursor: (cursor: SessionHistoryCursorState) => void
  applyCollapsedTurns: (entries: TranscriptEntry[], collapsedTurnIds: readonly number[]) => TranscriptEntry[]
  replaceTranscriptEntries: (entries: TranscriptEntry[], agentId: string | null) => void
  applyResponseLayout: () => void
  rebuildAuxiliaryAgentPane: (agentId: string) => void
  isCurrentSession: (sessionId: string) => boolean
}

export function createAgentPaneRefreshController(
  deps: AgentPaneRefreshControllerDeps,
) {
  let refreshAllGeneration = 0
  let nextTargetedGeneration = 0
  const agentGeneration = new Map<string, number>()

  const withEffectiveAgents = (session: RuntimeSession): RuntimeSession =>
    !isCompactedSessionReceipt(session) && Array.isArray(session.agents)
      ? session
      : { ...session, agents: [...deps.getCurrentAgents()] }

  const visibleAgentIdForSession = (session: RuntimeSession) => {
    const effective = withEffectiveAgents(session)
    return selectResponsePaneAgents(
      effective.agents,
      effective.focused_agent_id,
      deps.splitAgentResponseMode(),
      deps.maxAgentsPerScreen(),
    ).visibleTranscriptAgentId
  }

  const shouldRefreshForSessionChange = (nextSession: RuntimeSession) => {
    const effective = withEffectiveAgents(nextSession)
    return shouldRefreshAgentPanesForSessionChange({
      previousAgents: deps.getCurrentAgents(),
      nextAgents: effective.agents,
      splitAgentResponseMode: deps.splitAgentResponseMode(),
      currentFocusedAgentId: deps.getFocusedAgentId(),
      nextFocusedAgentId: sessionFocusedAgentId(effective),
    })
  }

  const loadPaneState = async (
    session: RuntimeSession,
    agents: readonly AgentInstance[],
  ) => {
    const nextPaneState = await refreshAgentPaneState<
      AgentInstance,
      TranscriptEntry,
      TranscriptEntry,
      SessionHistoryOutlineCursor
    >({
      session: { ...session, agents: [...agents] },
      hasTurnWorkForAgent: (agent) => sessionAgentHasTurnWork(session, agent.id),
      collapsedTurnIdsByAgent: deps.getCollapsedTurnIdsByAgent(),
      currentPaneEntriesByAgent: Object.fromEntries(
        session.agents.map((agent) => [agent.id, deps.currentAgentPaneEntries(agent.id)]),
      ),
      resolveVisibleAgentId: () => visibleAgentIdForSession(session),
      loadHistoryPage: (agentId, cursor) => deps.loadHistoryPage(session.id, agentId, cursor),
      hydrateEntries: (entries) => entries.map((entry) => ({ ...entry })),
      collapseHistoricalTurns: (entries) => entries,
      applyCollapsedTurns: deps.applyCollapsedTurns,
      reindexEntries: reindexTranscriptEntries,
      formatPreview: formatTranscriptPreview,
      preserveCollapsedTurnIds: true,
    })

    // Events keep arriving during history I/O. Reconcile against the current
    // stream at commit time, so an older page cannot cut off a received chunk.
    const paneEntries = Object.fromEntries(Object.entries(nextPaneState.paneEntries).map(([agentId, entries]) => {
      const current = deps.currentAgentPaneEntries(agentId)
      const next = sessionAgentHasTurnWork(session, agentId) && shouldPreferCurrentPaneEntries(current, entries)
        ? current.map(entry => ({ ...entry })) : entries
      return [agentId, retainKernelProjectionNotices(next, current, session.id)]
    }))
    return { ...nextPaneState, paneEntries,
      visibleEntries: nextPaneState.visibleAgentId && Object.prototype.hasOwnProperty.call(paneEntries, nextPaneState.visibleAgentId)
        ? paneEntries[nextPaneState.visibleAgentId] ?? []
        : [],
      previews: Object.fromEntries(Object.entries(paneEntries).map(([id, entries]) => [id, formatTranscriptPreview(entries)])),
    }
  }

  const refresh = async (incomingSession: RuntimeSession) => {
    const session = withEffectiveAgents(incomingSession)
    const generation = ++refreshAllGeneration
    agentGeneration.clear()
    const nextPaneState = await loadPaneState(session, session.agents)
    if (!deps.isCurrentSession(session.id) || generation !== refreshAllGeneration) return

    deps.pruneAuxiliaryAgentPanes(session)
    deps.setCollapsedTurnIdsByAgent(nextPaneState.collapsedTurnIdsByAgent)
    deps.setAgentPanePreviews(nextPaneState.previews)
    deps.setAgentPaneEntries(nextPaneState.paneEntries)
    deps.setNextHistoryCursor(
      nextPaneState.visibleAgentId && nextPaneState.visibleCursor
        ? { agentId: nextPaneState.visibleAgentId, cursor: nextPaneState.visibleCursor }
        : null,
    )
    const visibleEntries = nextPaneState.visibleAgentId
      && Object.prototype.hasOwnProperty.call(nextPaneState.paneEntries, nextPaneState.visibleAgentId)
      ? nextPaneState.paneEntries[nextPaneState.visibleAgentId]
      : nextPaneState.visibleEntries
    deps.replaceTranscriptEntries(
      visibleEntries?.map((entry) => ({ ...entry })) ?? [],
      nextPaneState.visibleAgentId,
    )
    deps.applyResponseLayout()
    if (!deps.splitAgentResponseMode()) {
      return
    }
    for (const agentId of splitPaneAuxiliaryAgentIds(
      session.agents,
      session.focused_agent_id,
      true,
      deps.maxAgentsPerScreen(),
    )) {
      deps.rebuildAuxiliaryAgentPane(agentId)
    }
  }

  const refreshAgentHistories = async (
    incomingSession: RuntimeSession,
    agentIds: readonly string[],
  ) => {
    const session = withEffectiveAgents(incomingSession)
    const requestedAgentIds = new Set(agentIds)
    const requestedAgents = session.agents.filter((agent) => requestedAgentIds.has(agent.id))
    if (requestedAgents.length === 0) {
      return
    }

    const baseAllGeneration = refreshAllGeneration
    const targetedGeneration = ++nextTargetedGeneration
    for (const agent of requestedAgents) {
      agentGeneration.set(agent.id, targetedGeneration)
    }

    const nextPaneState = await loadPaneState(session, requestedAgents)
    if (!deps.isCurrentSession(session.id) || refreshAllGeneration !== baseAllGeneration) {
      return
    }
    const activeRequestedIds = new Set(
      requestedAgents
        .filter((agent) => agentGeneration.get(agent.id) === targetedGeneration)
        .map((agent) => agent.id),
    )
    if (activeRequestedIds.size === 0) {
      return
    }

    const currentPaneEntries = Object.fromEntries(
      session.agents.map((agent) => [agent.id, deps.currentAgentPaneEntries(agent.id)]),
    )
    const currentCollapsedTurnIds = deps.getCollapsedTurnIdsByAgent()
    const mergedCollapsedTurnIds = Object.fromEntries(
      session.agents.flatMap((agent) => {
        const turnIds = activeRequestedIds.has(agent.id)
          ? (Object.prototype.hasOwnProperty.call(nextPaneState.collapsedTurnIdsByAgent, agent.id)
            ? nextPaneState.collapsedTurnIdsByAgent[agent.id]
            : undefined)
          : (Object.prototype.hasOwnProperty.call(currentCollapsedTurnIds, agent.id)
            ? currentCollapsedTurnIds[agent.id]
            : undefined)
        return turnIds && turnIds.length > 0 ? [[agent.id, [...turnIds]]] : []
      }),
    )
    const mergedPaneEntries = {
      ...currentPaneEntries,
      ...Object.fromEntries(
        Object.entries(nextPaneState.paneEntries)
          .filter(([agentId]) => activeRequestedIds.has(agentId))
          .map(([agentId, entries]) => [
            agentId,
            adoptLoadedLiveToolRows(
              entries ?? [],
              Object.prototype.hasOwnProperty.call(currentPaneEntries, agentId) ? currentPaneEntries[agentId] ?? [] : [],
            ),
          ]),
      ),
    }
    const mergedPreviews = Object.fromEntries(
      session.agents.map((agent) => [
        agent.id,
        formatTranscriptPreview(
          Object.prototype.hasOwnProperty.call(mergedPaneEntries, agent.id) ? mergedPaneEntries[agent.id] ?? [] : [],
        ),
      ]),
    )

    deps.pruneAuxiliaryAgentPanes(session)
    deps.setCollapsedTurnIdsByAgent(mergedCollapsedTurnIds)
    deps.setAgentPanePreviews(mergedPreviews)
    deps.setAgentPaneEntries(mergedPaneEntries)

    const visibleAgentId = visibleAgentIdForSession(session)
    if (visibleAgentId && activeRequestedIds.has(visibleAgentId)) {
      deps.setNextHistoryCursor(
        nextPaneState.visibleCursor
          ? { agentId: visibleAgentId, cursor: nextPaneState.visibleCursor }
          : null,
      )
      const nextVisible = Object.prototype.hasOwnProperty.call(mergedPaneEntries, visibleAgentId)
        ? mergedPaneEntries[visibleAgentId]
        : undefined
      deps.replaceTranscriptEntries(
        nextVisible?.map((entry) => ({ ...entry })) ?? [],
        visibleAgentId,
      )
    }

    deps.applyResponseLayout()
    if (!deps.splitAgentResponseMode()) {
      return
    }
    const auxiliaryAgentIds = new Set(splitPaneAuxiliaryAgentIds(
      session.agents,
      session.focused_agent_id,
      true,
      deps.maxAgentsPerScreen(),
    ))
    for (const agent of requestedAgents) {
      if (activeRequestedIds.has(agent.id) && auxiliaryAgentIds.has(agent.id)) {
        deps.rebuildAuxiliaryAgentPane(agent.id)
      }
    }
  }

  return {
    refresh,
    refreshAgentHistories,
    shouldRefreshForSessionChange,
  }
}
