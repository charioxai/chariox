import {
  transcriptHistoryFragmentsAreAdjacent,
} from "@chariox/kernel-client/session-history-fragments"

export type HistoryFragmentEntry = {
  id: number
  historyEntryIndex?: number
  historyFragmentStart?: number
  historyFragmentEnd?: number
}

export function findPrependedHistoryMergedHeadId(
  olderEntries: HistoryFragmentEntry[],
  currentEntries: HistoryFragmentEntry[],
) {
  if (olderEntries.length === 0 || currentEntries.length === 0) {
    return null
  }

  const tail = olderEntries.at(-1)
  const head = currentEntries[0]
  if (!tail || !head) {
    return null
  }
  if (!transcriptHistoryFragmentsAreAdjacent(tail, head)) {
    return null
  }

  return head.id
}

function finiteOrZero(value: number): number {
  return Number.isFinite(value) ? value : 0
}

export function computePrependedHistoryScrollTop(
  previousScrollTop: number,
  previousScrollHeight: number,
  nextScrollHeight: number,
  viewportHeight: number,
) {
  const heightDelta = Number.isFinite(previousScrollHeight) && Number.isFinite(nextScrollHeight)
    ? Math.max(0, nextScrollHeight - previousScrollHeight)
    : 0
  return clampScrollTop(finiteOrZero(previousScrollTop) + heightDelta, nextScrollHeight, viewportHeight)
}

export function computeAnchoredScrollTop(
  anchorViewportOffset: number | null,
  nextAnchorY: number | null,
  nextScrollHeight: number,
  viewportHeight: number,
) {
  if (
    anchorViewportOffset === null
    || nextAnchorY === null
    || !Number.isFinite(anchorViewportOffset)
    || !Number.isFinite(nextAnchorY)
  ) {
    return null
  }
  return clampScrollTop(nextAnchorY - anchorViewportOffset, nextScrollHeight, viewportHeight)
}

export function computeCollapsedHistoryScrollTop(
  previousScrollTop: number,
  previousScrollHeight: number,
  nextScrollHeight: number,
  viewportHeight: number,
) {
  const heightDelta = Number.isFinite(previousScrollHeight) && Number.isFinite(nextScrollHeight)
    ? Math.max(0, previousScrollHeight - nextScrollHeight)
    : 0
  return clampScrollTop(finiteOrZero(previousScrollTop) - heightDelta, nextScrollHeight, viewportHeight)
}

export function clampScrollTop(
  scrollTop: number,
  scrollHeight: number,
  viewportHeight: number,
) {
  const maxScrollTop = Math.max(0, finiteOrZero(scrollHeight) - finiteOrZero(viewportHeight))
  return Math.max(0, Math.min(finiteOrZero(scrollTop), maxScrollTop))
}

export function findTurnPromptScrollTarget(
  promptOffsets: number[],
  scrollTop: number,
  direction: "previous" | "next",
) {
  const offsets = promptOffsets.filter((offset) => Number.isFinite(offset))
  if (offsets.length === 0) {
    return null
  }

  if (offsets.length === 1) {
    return offsets[0]
  }

  const safeScrollTop = finiteOrZero(scrollTop)
  // Find which prompt is currently in view (at or just above the scroll position)
  let currentIndex = 0
  for (let i = 0; i < offsets.length; i++) {
    const offset = offsets[i]
    if (offset !== undefined && offset <= safeScrollTop + 5) {
      currentIndex = i
    } else {
      break
    }
  }

  if (direction === "previous") {
    // Already at the first prompt, stay there
    const prevIndex = Math.max(0, currentIndex - 1)
    return offsets[prevIndex] ?? null
  }

  // direction === "next"
  // Already at the last prompt, stay there
  const nextIndex = Math.min(offsets.length - 1, currentIndex + 1)
  return offsets[nextIndex] ?? null
}

export function promptTurnNavigationDirectionForKey(options: {
  attached: boolean
  keyName: string
  eventType?: string | undefined
  shift?: boolean | undefined
  promptText?: string | undefined
}): "previous" | "next" | null {
  if (!options.attached || options.eventType === "release") {
    return null
  }
  if (!options.shift || (options.promptText ?? "").trim()) {
    return null
  }
  if (options.keyName === "up") {
    return "previous"
  }
  if (options.keyName === "down") {
    return "next"
  }
  return null
}
