export type PromptDraftPersistRequest = {
  sessionId: string
  promptDraft: string
}

type PromptDraftPersistControllerOptions<TimerHandle> = {
  delayMs: number
  scheduleTimer: (callback: () => void, delayMs: number) => TimerHandle
  clearTimer: (timer: TimerHandle) => void
  persistPromptDraft: (request: PromptDraftPersistRequest) => Promise<void>
  onPersistError?: (error: unknown, request: PromptDraftPersistRequest) => void
}

export type PromptDraftPersistController = {
  schedule(sessionId: string, promptDraft: string): void
  flush(): Promise<void>
  clearTimer(): void
  clearPending(): void
}

export function createPromptDraftPersistController<TimerHandle>(
  options: PromptDraftPersistControllerOptions<TimerHandle>,
): PromptDraftPersistController {
  let pendingTimer: TimerHandle | undefined
  let pendingRequest: PromptDraftPersistRequest | null = null
  let timerGeneration = 0
  let inFlightPersist: Promise<void> | null = null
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

  const takePendingRequest = () => {
    const request = pendingRequest
    pendingRequest = null
    return request
  }

  const persist = async (request: PromptDraftPersistRequest) => {
    const run = (async () => {
      await options.persistPromptDraft(request)
    })()
    const tracked = run.then(() => undefined, () => undefined)
    inFlightPersist = tracked
    try {
      await run
    } finally {
      if (inFlightPersist === tracked) {
        inFlightPersist = null
      }
    }
  }

  return {
    schedule(sessionId, promptDraft) {
      pendingRequest = { sessionId, promptDraft }
      clearPendingTimer()
      const generation = timerGeneration
      pendingTimer = options.scheduleTimer(() => {
        if (generation !== timerGeneration) {
          return
        }
        pendingTimer = undefined
        const request = takePendingRequest()
        if (!request) {
          return
        }
        void persist(request).catch((error) => {
          options.onPersistError?.(error, request)
        })
      }, safeDelayMs)
    },
    async flush() {
      clearPendingTimer()
      const request = takePendingRequest()
      if (request) {
        await persist(request)
        return
      }
      if (inFlightPersist) {
        await inFlightPersist
      }
    },
    clearTimer() {
      clearPendingTimer()
    },
    clearPending() {
      pendingRequest = null
      clearPendingTimer()
    },
  }
}
