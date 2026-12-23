import type { TranscriptEntry } from "./cli-types.js"
import { computeTranscriptRebuildScrollTop } from "./background-effects.js"
import {
  compactTranscriptDisplayEntries,
  projectCompactTranscriptDisplayState,
  type TranscriptDisplayProjection,
} from "@chariox/kernel-client/transcript-display-state"
import { stitchPrependedHistoryTranscript } from "@chariox/kernel-client/session-history-transcript"

export type PrimaryTranscriptEntryScrollbox = {
  scrollTop: number
  scrollLeft: number
  scrollHeight: number
  height: number
  scrollTo: (position: { x: number; y: number }) => unknown
  requestRender: () => unknown
}

export type PrimaryTranscriptEntryControllerDeps = {
  getScrollbox: () => PrimaryTranscriptEntryScrollbox | undefined
  getEntries: () => TranscriptEntry[]
  getVisibleTranscriptAgentId: () => string | null
  collapsedTurnIdsForAgent: (agentId: string | null | undefined) => readonly number[]
  clearToolState: () => void
  setEntries: (entries: TranscriptEntry[]) => void
  setEntryCounter: (counter: number) => void
  setCurrentTurnId: (turnId: number | null) => void
  setNextTurnId: (turnId: number) => void
  setMountedTranscriptAgentId: (agentId: string | null) => void
  setLastScrollTop: (scrollTop: number) => void
  rebuildTranscript: () => void
  syncVisibleTranscriptPreview: (
    agentId: string | null | undefined,
    entries: readonly TranscriptEntry[],
  ) => void
  restorePrependedHistory: (options: {
    scrollbox: PrimaryTranscriptEntryScrollbox
    previousScrollTop: number
    previousScrollHeight: number
    previousViewportHeight: number
  }) => Promise<void>
}

export function createPrimaryTranscriptEntryController(deps: PrimaryTranscriptEntryControllerDeps) {
  const applyProjection = (projection: TranscriptDisplayProjection<TranscriptEntry>) => {
    deps.setCurrentTurnId(projection.currentTurnId)
    deps.setNextTurnId(projection.nextTurnId)
    deps.setEntries(projection.entries)
    deps.setEntryCounter(projection.entryCounter)
  }

  const replaceEntries = (
    nextEntries: TranscriptEntry[],
    transcriptAgentId: string | null = deps.getVisibleTranscriptAgentId(),
  ) => {
    const scrollbox = deps.getScrollbox()
    const previousScrollTop = finiteNonNegative(scrollbox?.scrollTop)
    const previousScrollHeight = finiteNonNegative(scrollbox?.scrollHeight)
    const previousViewportHeight = finiteNonNegative(scrollbox?.height)
    const projection = projectCompactTranscriptDisplayState(
      nextEntries,
      deps.collapsedTurnIdsForAgent(transcriptAgentId),
    )
    deps.clearToolState()
    applyProjection(projection)
    deps.rebuildTranscript()
    deps.setMountedTranscriptAgentId(transcriptAgentId)

    if (scrollbox && deps.getScrollbox() === scrollbox) {
      const nextScrollTop = finiteNonNegative(computeTranscriptRebuildScrollTop({
        previousScrollTop,
        previousScrollHeight,
        nextScrollHeight: finiteNonNegative(scrollbox.scrollHeight),
        viewportHeight: previousViewportHeight,
      }))
      scrollbox.scrollTo({ x: finiteNonNegative(scrollbox.scrollLeft), y: nextScrollTop })
      scrollbox.requestRender()
      deps.setLastScrollTop(finiteNonNegative(scrollbox.scrollTop))
    } else {
      deps.setLastScrollTop(finiteNonNegative(deps.getScrollbox()?.scrollTop))
    }
    deps.syncVisibleTranscriptPreview(transcriptAgentId, projection.entries)
  }

  const prependEntries = async (nextEntries: TranscriptEntry[]) => {
    const sanitizedEntries = compactTranscriptDisplayEntries(nextEntries)
    if (sanitizedEntries.length === 0) {
      return
    }

    const currentEntries = compactTranscriptDisplayEntries(deps.getEntries())
    const scrollbox = deps.getScrollbox()
    const previousScrollHeight = finiteNonNegative(scrollbox?.scrollHeight)
    const previousScrollTop = finiteNonNegative(scrollbox?.scrollTop)
    const previousViewportHeight = finiteNonNegative(scrollbox?.height)
    const projection = projectCompactTranscriptDisplayState(
      stitchPrependedHistoryTranscript(sanitizedEntries, currentEntries) as TranscriptEntry[],
      deps.collapsedTurnIdsForAgent(deps.getVisibleTranscriptAgentId()),
    )
    applyProjection(projection)
    deps.rebuildTranscript()

    const nextScrollbox = deps.getScrollbox()
    if (nextScrollbox) {
      await deps.restorePrependedHistory({
        scrollbox: nextScrollbox,
        previousScrollTop,
        previousScrollHeight,
        previousViewportHeight,
      })
    }
  }

  return {
    replaceEntries,
    prependEntries,
  }
}

function finiteNonNegative(value: number | undefined): number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : 0
}
