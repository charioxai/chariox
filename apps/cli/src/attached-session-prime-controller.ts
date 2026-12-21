import type {
  RuntimeSession,
  SessionHistoryCursorState,
  SessionHistoryOutline,
  TranscriptEntry,
} from "./cli-types.js"
import { selectResponsePaneAgents } from "@chariox/kernel-client/response-pane-selection"
import {
  sessionHistoryCursorForVisibleAgent,
} from "@chariox/kernel-client/session-history-outline"
import {
  deferredSessionHistoryRoomNotices,
  hydrateSessionHistoryOutlineAgentEntries,
} from "@chariox/kernel-client/session-history-transcript"
import type { SessionHistoryPageEntry } from "@chariox/kernel-client/kernel-types"
import { formatTranscriptPreview } from "@chariox/kernel-client/session-history-preview"
import { reindexTranscriptEntries } from "@chariox/kernel-client/transcript-entry-state"

export type AttachedSessionPrimeControllerDeps = {
  splitAgentResponseMode: () => boolean
  maxAgentsPerScreen: () => number
  loadSessionHistoryOutline: (sessionId: string, agentIds: readonly string[]) => Promise<SessionHistoryOutline>
  setAgentPaneEntries: (agentId: string, entries: TranscriptEntry[]) => void
  setAgentPanePreview: (agentId: string, preview: string) => void
  replaceTranscriptEntries: (entries: TranscriptEntry[], agentId: string | null) => void
  setNextHistoryCursor: (cursor: SessionHistoryCursorState) => void
  setDeferredRoomNotices?: (sessionId: string, agentId: string, notices: SessionHistoryPageEntry[]) => void
}

export function createAttachedSessionPrimeController(
  deps: AttachedSessionPrimeControllerDeps,
) {
  const prime = async (session: RuntimeSession, owned: () => boolean = () => true) => {
    // The attachment controller owns prompt-history generations. Transcript
    // priming must not invalidate its in-flight read after a room switch.
    const visibleAgentId = selectResponsePaneAgents(
      session.agents,
      session.focused_agent_id,
      deps.splitAgentResponseMode(),
      deps.maxAgentsPerScreen(),
    ).visibleTranscriptAgentId

    if (!visibleAgentId) {
      if (!owned()) return
      deps.replaceTranscriptEntries([], null)
      deps.setNextHistoryCursor(null)
      return
    }

    const outline = await deps.loadSessionHistoryOutline(
      session.id,
      session.agents.map((agent) => agent.id),
    )
    if (!owned()) return
    const outlineAgents = Array.isArray(outline?.agents) ? outline.agents : []
    const outlineNotices = Array.isArray(outline?.notices) ? outline.notices : []
    const entriesByAgent = new Map(outlineAgents.map((agent) => {
      return [
        agent.agent_id,
        reindexTranscriptEntries(
          hydrateSessionHistoryOutlineAgentEntries(
            agent,
            agent.agent_id === visibleAgentId && outlineNotices.length
              ? { roomNotices: outlineNotices }
              : undefined,
          ),
          0,
        ),
      ]
    }))
    for (const [agentId, entries] of entriesByAgent) {
      deps.setAgentPaneEntries(agentId, cloneTranscriptEntries(entries))
      deps.setAgentPanePreview(agentId, formatTranscriptPreview(entries))
    }
    const preparedEntries = entriesByAgent.get(visibleAgentId) ?? []
    const visibleOutlineAgent = outlineAgents.find((agent) => agent.agent_id === visibleAgentId)
    deps.setDeferredRoomNotices?.(
      session.id,
      visibleAgentId,
      visibleOutlineAgent
        ? deferredSessionHistoryRoomNotices(visibleOutlineAgent, outlineNotices)
        : [],
    )

    deps.replaceTranscriptEntries(cloneTranscriptEntries(preparedEntries), visibleAgentId)
    deps.setNextHistoryCursor(
      outlineAgents.length > 0
        ? sessionHistoryCursorForVisibleAgent({ ...outline, agents: outlineAgents, notices: outlineNotices }, visibleAgentId)
        : null,
    )
  }

  return {
    prime,
  }
}

function cloneTranscriptEntries(entries: TranscriptEntry[]) {
  return entries.map((entry) => ({ ...entry }))
}
