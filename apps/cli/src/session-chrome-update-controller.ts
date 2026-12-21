type SessionChromeUpdateControllerOptions<TimerHandle> = {
  delayMs: number
  scheduleTimer: (callback: () => void, delayMs: number) => TimerHandle
  clearTimer: (timer: TimerHandle) => void
  isBatched: () => boolean
  isDisposed?: () => boolean
  applyUpdate: () => void
}

export type SessionChromeUpdateController = {
  request(throttle: boolean): void
  flush(): void
  flushDeferred(): void
  clearTimer(): void
}

export function createSessionChromeUpdateController<TimerHandle>(
  options: SessionChromeUpdateControllerOptions<TimerHandle>,
): SessionChromeUpdateController {
  const delayMs = Number.isFinite(options.delayMs) && options.delayMs > 0 ? options.delayMs : 0
  let pendingTimer: TimerHandle | undefined
  let timerGeneration = 0
  let deferredUpdate = false

  const clearPendingTimer = () => {
    timerGeneration += 1
    if (pendingTimer === undefined) {
      return
    }
    options.clearTimer(pendingTimer)
    pendingTimer = undefined
  }

  const applyOrDefer = () => {
    if (options.isDisposed?.()) return
    if (options.isBatched()) {
      deferredUpdate = true
      return
    }
    options.applyUpdate()
  }

  const flush = () => {
    clearPendingTimer()
    applyOrDefer()
  }

  return {
    request(throttle) {
      if (options.isDisposed?.()) return
      if (options.isBatched()) {
        deferredUpdate = true
        return
      }
      if (!throttle) {
        flush()
        return
      }
      if (pendingTimer !== undefined) {
        return
      }
      const generation = ++timerGeneration
      pendingTimer = options.scheduleTimer(() => {
        if (generation !== timerGeneration) {
          return
        }
        pendingTimer = undefined
        applyOrDefer()
      }, delayMs)
    },
    flush,
    flushDeferred() {
      if (!deferredUpdate) {
        return
      }
      deferredUpdate = false
      flush()
    },
    clearTimer() {
      clearPendingTimer()
    },
  }
}
