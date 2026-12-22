import {
  evaluateTranscriptScrollMonitor,
  shouldLoadShortViewportHistory,
} from "./background-effects.js"

export type TranscriptHistoryAutoloadScrollbox = {
  height: number
  scrollHeight: number
  scrollTop: number
}

type TranscriptHistoryAutoloadControllerOptions = {
  scheduleTimer: (callback: () => void, delayMs: number) => void
  getScrollbox: () => TranscriptHistoryAutoloadScrollbox | null | undefined
  isScrollRestoring: () => boolean
  isAttached: () => boolean
  isLoadingHistory: () => boolean
  hasMoreHistory: () => boolean
  getLastScrollTop: () => number
  setLastScrollTop: (scrollTop: number) => void
  loadOlderHistory: () => Promise<boolean | void> | boolean | void
}

export type TranscriptHistoryAutoloadController = {
  monitorScroll(): void
  maybeLoadForShortViewport(): void
  scheduleShortViewportCheck(): void
}

export function createTranscriptHistoryAutoloadController(
  options: TranscriptHistoryAutoloadControllerOptions,
): TranscriptHistoryAutoloadController {
  let controller: TranscriptHistoryAutoloadController
  let loadInFlight = false
  const finiteMetric = (value: number | undefined) => (
    typeof value === "number" && Number.isFinite(value) ? value : 0
  )
  const requestLoad = () => {
    if (loadInFlight) {
      return
    }
    loadInFlight = true
    let result: Promise<boolean | void> | boolean | void
    try {
      result = options.loadOlderHistory()
    } catch (_err) {
      loadInFlight = false
      return
    }
    void Promise.resolve(result).then((loaded) => {
      loadInFlight = false
      if (loaded === true && options.isAttached()) {
        controller.scheduleShortViewportCheck()
      }
    }, () => {
      loadInFlight = false
    })
  }

  controller = {
    monitorScroll() {
      const scrollbox = options.getScrollbox()
      const decision = evaluateTranscriptScrollMonitor({
        hasScrollbox: Boolean(scrollbox),
        pendingHistoryScrollRestore: options.isScrollRestoring() ? 1 : 0,
        currentScrollTop: finiteMetric(scrollbox?.scrollTop),
        lastTranscriptScrollTop: finiteMetric(options.getLastScrollTop()),
        hasMoreHistory: options.hasMoreHistory(),
        loadingHistory: options.isLoadingHistory(),
      })
      if (decision.shouldLoadOlderHistory) {
        requestLoad()
      }
      options.setLastScrollTop(decision.nextLastScrollTop)
    },
    maybeLoadForShortViewport() {
      const scrollbox = options.getScrollbox()
      if (shouldLoadShortViewportHistory({
        hasScrollbox: Boolean(scrollbox),
        attached: options.isAttached(),
        loadingHistory: options.isLoadingHistory(),
        hasMoreHistory: options.hasMoreHistory(),
        scrollTop: finiteMetric(scrollbox?.scrollTop),
        scrollHeight: finiteMetric(scrollbox?.scrollHeight),
        viewportHeight: finiteMetric(scrollbox?.height),
      })) {
        requestLoad()
      }
    },
    scheduleShortViewportCheck() {
      options.scheduleTimer(() => {
        controller.maybeLoadForShortViewport()
      }, 0)
    },
  }

  return controller
}
