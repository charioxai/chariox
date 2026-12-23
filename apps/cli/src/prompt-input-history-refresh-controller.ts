type PromptInputHistoryRefreshControllerOptions<TimerHandle> = {
  delayMs: number
  scheduleTimer: (callback: () => void, delayMs: number) => TimerHandle
  clearTimer: (timer: TimerHandle) => void
  refreshHistory: (sessionId: string) => Promise<void>
  onRefreshError?: (error: unknown, sessionId: string) => void
}

export type PromptInputHistoryRefreshController = {
  refresh(sessionId: string): Promise<void>
  schedule(sessionId: string): void
  clearTimer(): void
}

export function createPromptInputHistoryRefreshController<TimerHandle>(
  options: PromptInputHistoryRefreshControllerOptions<TimerHandle>,
): PromptInputHistoryRefreshController {
  let refreshInFlight: Promise<void> | null = null
  let pendingTimer: TimerHandle | undefined
  let timerGeneration = 0
  const safeDelayMs = typeof options.delayMs === "number" && Number.isFinite(options.delayMs) && options.delayMs >= 0
    ? options.delayMs
    : 0

  const clearPendingTimer = () => {
    timerGeneration += 1
    if (pendingTimer === undefined) {
      return
    }
    options.clearTimer(pendingTimer)
    pendingTimer = undefined
  }

  const refresh = (sessionId: string) => {
    if (refreshInFlight) {
      return refreshInFlight
    }
    const pending = options.refreshHistory(sessionId)
      .finally(() => {
        if (refreshInFlight === pending) {
          refreshInFlight = null
        }
      })
    refreshInFlight = pending
    return pending
  }

  return {
    refresh,
    schedule(sessionId) {
      if (pendingTimer !== undefined) {
        return
      }
      const generation = ++timerGeneration
      pendingTimer = options.scheduleTimer(() => {
        if (generation !== timerGeneration) {
          return
        }
        pendingTimer = undefined
        void refresh(sessionId).catch((error) => {
          options.onRefreshError?.(error, sessionId)
        })
      }, safeDelayMs)
    },
    clearTimer() {
      clearPendingTimer()
    },
  }
}
