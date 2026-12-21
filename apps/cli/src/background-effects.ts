export type TranscriptScrollMonitorDecision = {
  shouldLoadOlderHistory: boolean
  nextLastScrollTop: number
}

type TranscriptScrollMonitorOptions = {
  hasScrollbox: boolean
  pendingHistoryScrollRestore: number
  currentScrollTop: number
  lastTranscriptScrollTop: number
  hasMoreHistory: boolean
  loadingHistory: boolean
  historyLoadingSuppressed?: boolean
}

type ShortViewportHistoryOptions = {
  hasScrollbox: boolean
  attached: boolean
  loadingHistory: boolean
  hasMoreHistory: boolean
  historyLoadingSuppressed?: boolean
  scrollTop: number
  scrollHeight: number
  viewportHeight: number
}

type TranscriptRebuildScrollOptions = {
  previousScrollTop: number
  previousScrollHeight: number
  nextScrollHeight: number
  viewportHeight: number
}

function finiteOrZero(value: number): number {
  return Number.isFinite(value) ? value : 0
}

export function evaluateTranscriptScrollMonitor(
  options: TranscriptScrollMonitorOptions,
): TranscriptScrollMonitorDecision {
  const safeLast = finiteOrZero(options.lastTranscriptScrollTop)
  if (!options.hasScrollbox || options.pendingHistoryScrollRestore > 0 || !Number.isFinite(options.currentScrollTop)) {
    return {
      shouldLoadOlderHistory: false,
      nextLastScrollTop: safeLast,
    }
  }
  if (options.historyLoadingSuppressed) {
    return {
      shouldLoadOlderHistory: false,
      nextLastScrollTop: options.currentScrollTop,
    }
  }

  return {
    shouldLoadOlderHistory:
      options.currentScrollTop === 0
      && safeLast > 0
      && options.hasMoreHistory
      && !options.loadingHistory,
    nextLastScrollTop: options.currentScrollTop,
  }
}

export function shouldLoadShortViewportHistory(
  options: ShortViewportHistoryOptions,
): boolean {
  if (
    !options.hasScrollbox
    || !options.attached
    || options.loadingHistory
    || !options.hasMoreHistory
    || options.historyLoadingSuppressed
    || !Number.isFinite(options.scrollTop)
    || !Number.isFinite(options.scrollHeight)
    || !Number.isFinite(options.viewportHeight)
  ) {
    return false
  }
  return options.scrollTop === 0 && options.scrollHeight <= options.viewportHeight
}

export function computeTranscriptRebuildScrollTop(
  options: TranscriptRebuildScrollOptions,
): number {
  const viewportHeight = finiteOrZero(options.viewportHeight)
  const previousScrollHeight = finiteOrZero(options.previousScrollHeight)
  const nextScrollHeight = finiteOrZero(options.nextScrollHeight)
  const previousScrollTop = finiteOrZero(options.previousScrollTop)
  const previousMaxScrollTop = Math.max(0, previousScrollHeight - viewportHeight)
  const nextMaxScrollTop = Math.max(0, nextScrollHeight - viewportHeight)
  const wasAtBottom = previousMaxScrollTop === 0 || previousScrollTop >= previousMaxScrollTop - 1
  if (wasAtBottom) {
    return nextMaxScrollTop
  }
  return Math.max(0, Math.min(previousScrollTop, nextMaxScrollTop))
}

export function nextWaitingRoomIntroStep(
  attached: boolean,
  introStep: number,
  maxIntroStep = 12,
): number | null {
  if (attached || introStep >= maxIntroStep) {
    return null
  }
  return introStep + 1
}
