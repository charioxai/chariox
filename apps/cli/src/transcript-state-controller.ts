import { toggleTranscriptDetails } from "./transcript-details-controller.js"
import type { TranscriptEntry } from "./cli-types.js"
import type { SessionHistoryBlobContent } from "./cli-types.js"
import {
  markSessionHistoryBlobLoading,
  replaceSessionHistoryBlobPlaceholder,
  resolveSessionHistoryBlobLoadTarget,
} from "@chariox/kernel-client/session-history-transcript"
import {
  cloneCompactTranscriptDisplayEntries,
  projectCompactTranscriptDisplayState,
  projectTranscriptBlobToggleDisplayState,
  projectTranscriptTurnToggleDisplayState,
} from "@chariox/kernel-client/transcript-display-state"
import {
  computeMaxTranscriptEntryId,
  createNextTranscriptEntry,
  shouldSkipConsecutiveTranscriptEntry,
  transcriptEntryRuntimeOptions,
} from "@chariox/kernel-client/transcript-entry-state"

export type TranscriptStateControllerDeps = {
  entries: () => TranscriptEntry[]
  setEntries: (entries: TranscriptEntry[]) => void
  entryCounter: () => number
  setEntryCounter: (value: number) => void
  currentTurnId: () => number | null
  visibleTranscriptAgentId: () => string | null | undefined
  collapsedTurnIdsForAgent: (agentId: string | null | undefined) => readonly number[]
  setExpandedTurnState: (agentId: string | null | undefined, turnId: number, expanded: boolean) => void
  persistVisibleTranscriptEntries: (entries: TranscriptEntry[]) => void
  currentAgentPaneEntries?: (agentId: string) => TranscriptEntry[]
  setAgentTranscriptEntries?: (agentId: string, entries: TranscriptEntry[]) => void
  reconcileMountedTranscript: (currentEntries: TranscriptEntry[], nextEntries: TranscriptEntry[]) => void
  retainPromptFocus: () => void
  enforceTranscriptRetention: () => void
  loadHistoryBlobContent?: (agentId: string, blobId: string) => Promise<SessionHistoryBlobContent>
  loadHistoryBlobContents?: (agentId: string, blobIds: readonly string[]) => Promise<SessionHistoryBlobContent[]>
  formatError?: (error: unknown) => string
}

export function createTranscriptStateController(deps: TranscriptStateControllerDeps) {
  const applyVisibleState = (
    nextEntries: TranscriptEntry[],
    agentId: string | null | undefined = deps.visibleTranscriptAgentId(),
    turnIds = deps.collapsedTurnIdsForAgent(agentId),
  ) => {
    const projection = projectCompactTranscriptDisplayState(nextEntries, turnIds)
    deps.setEntries(projection.entries)
    deps.setEntryCounter(projection.entryCounter)
    return projection.entries
  }

  const toggleTurn = (turnId: number | null | undefined, toggleEntryId?: number) => {
    if (turnId === null || turnId === undefined || !Number.isFinite(turnId)) {
      return
    }
    const currentEntries = cloneCompactTranscriptDisplayEntries(deps.entries())
    const agentId = deps.visibleTranscriptAgentId()
    const projection = projectTranscriptTurnToggleDisplayState(
      currentEntries,
      turnId,
      deps.collapsedTurnIdsForAgent(agentId),
      toggleEntryId,
    )
    if (!projection) {
      return
    }
    deps.setExpandedTurnState(agentId, turnId, projection.expanded)
    deps.setEntries(projection.entries)
    deps.setEntryCounter(projection.entryCounter)
    deps.persistVisibleTranscriptEntries(projection.entries)
    deps.reconcileMountedTranscript(currentEntries, projection.entries)
    deps.retainPromptFocus()
  }

  const toggleBlob = (entryId: number, collapsed: boolean) => {
    const currentEntries = cloneCompactTranscriptDisplayEntries(deps.entries())
    const agentId = deps.visibleTranscriptAgentId()
    const target = currentEntries.find((entry) => entry.id === entryId)
    const loadTarget = resolveSessionHistoryBlobLoadTarget(target, collapsed)
    if (loadTarget && deps.loadHistoryBlobContent) {
      const loadingEntries = markSessionHistoryBlobLoading(currentEntries, loadTarget.blobId, true) as TranscriptEntry[]
      deps.setEntries(loadingEntries)
      deps.persistVisibleTranscriptEntries(loadingEntries)
      deps.reconcileMountedTranscript(currentEntries, loadingEntries)
      deps.retainPromptFocus()
      const startedAgentId = agentId
      const settleBackgroundBlob = (transform: (backgroundEntries: TranscriptEntry[]) => TranscriptEntry[]) => {
        if (!startedAgentId || !deps.currentAgentPaneEntries || !deps.setAgentTranscriptEntries) {
          return
        }
        const backgroundEntries = cloneCompactTranscriptDisplayEntries(deps.currentAgentPaneEntries(startedAgentId))
        if (!backgroundEntries.some((entry) => entry.historyBlobId === loadTarget.blobId)) {
          return
        }
        deps.setAgentTranscriptEntries(startedAgentId, transform(backgroundEntries))
      }
      let pendingLoad: Promise<SessionHistoryBlobContent>
      try {
        pendingLoad = Promise.resolve(deps.loadHistoryBlobContent(loadTarget.agentId, loadTarget.blobId))
      } catch (error) {
        pendingLoad = Promise.reject(error)
      }
      void pendingLoad
        .then((content) => {
          if (deps.visibleTranscriptAgentId() !== startedAgentId) {
            settleBackgroundBlob((backgroundEntries) => replaceSessionHistoryBlobPlaceholder(
              backgroundEntries,
              loadTarget.blobId,
              content,
              deps.collapsedTurnIdsForAgent(startedAgentId),
            ) as TranscriptEntry[])
            return
          }
          const latestEntries = cloneCompactTranscriptDisplayEntries(deps.entries())
          const nextEntries = replaceSessionHistoryBlobPlaceholder(
            latestEntries,
            loadTarget.blobId,
            content,
            deps.collapsedTurnIdsForAgent(startedAgentId),
          ) as TranscriptEntry[]
          deps.setEntries(nextEntries)
          deps.setEntryCounter(computeMaxTranscriptEntryId(nextEntries))
          deps.persistVisibleTranscriptEntries(nextEntries)
          deps.reconcileMountedTranscript(latestEntries, nextEntries)
          deps.retainPromptFocus()
        })
        .catch((error) => {
          const errorMessage = deps.formatError?.(error) ?? String(error)
          if (deps.visibleTranscriptAgentId() !== startedAgentId) {
            settleBackgroundBlob((backgroundEntries) => markSessionHistoryBlobLoading(
              backgroundEntries,
              loadTarget.blobId,
              false,
              errorMessage,
            ) as TranscriptEntry[])
            return
          }
          const latestEntries = cloneCompactTranscriptDisplayEntries(deps.entries())
          const nextEntries = markSessionHistoryBlobLoading(
            latestEntries,
            loadTarget.blobId,
            false,
            errorMessage,
          ) as TranscriptEntry[]
          deps.setEntries(nextEntries)
          deps.persistVisibleTranscriptEntries(nextEntries)
          deps.reconcileMountedTranscript(latestEntries, nextEntries)
          deps.retainPromptFocus()
        })
      return
    }
    const projection = projectTranscriptBlobToggleDisplayState(
      currentEntries,
      entryId,
      deps.collapsedTurnIdsForAgent(agentId),
      collapsed,
    )
    if (!projection) {
      return
    }
    deps.setEntries(projection.entries)
    deps.setEntryCounter(projection.entryCounter)
    deps.persistVisibleTranscriptEntries(projection.entries)
    deps.reconcileMountedTranscript(currentEntries, projection.entries)
    deps.retainPromptFocus()
  }

  const appendEntry = (
    entry: Omit<TranscriptEntry, "id">,
    turnIds = deps.collapsedTurnIdsForAgent(deps.visibleTranscriptAgentId()),
  ) => {
    const previousEntry = deps.entries().at(-1)
    if (shouldSkipConsecutiveTranscriptEntry(previousEntry, entry)) {
      return null
    }
    const currentEntries = cloneCompactTranscriptDisplayEntries(deps.entries())
    const runtimeOptions = transcriptEntryRuntimeOptions({
      entryCounter: deps.entryCounter(),
      currentTurnId: deps.currentTurnId(),
    })
    const nextEntry = createNextTranscriptEntry<TranscriptEntry, Omit<TranscriptEntry, "id">>(
      currentEntries,
      entry,
      runtimeOptions,
    )
    const nextEntries = applyVisibleState(
      [...currentEntries, nextEntry],
      deps.visibleTranscriptAgentId(),
      turnIds,
    )
    deps.persistVisibleTranscriptEntries(nextEntries)
    deps.reconcileMountedTranscript(currentEntries, nextEntries)
    deps.enforceTranscriptRetention()
    return nextEntry
  }

  // Ctrl+O: expand every collapsed tool / thought row, or collapse them all
  // when none is collapsed — the keyboard path when app mouse is off.
  const toggleAllBlobs = () => toggleTranscriptDetails({
    entries: deps.entries,
    collapsedTurns: () => deps.collapsedTurnIdsForAgent(deps.visibleTranscriptAgentId()),
    load: deps.loadHistoryBlobContents,
    formatError: deps.formatError,
    commit: (current, next) => {
      deps.setEntries(next)
      deps.setEntryCounter(computeMaxTranscriptEntryId(next))
      deps.persistVisibleTranscriptEntries(next)
      deps.reconcileMountedTranscript(current, next)
      deps.retainPromptFocus()
    },
  })

  return {
    appendEntry,
    applyVisibleState,
    toggleBlob,
    toggleAllBlobs,
    toggleTurn,
  }
}
