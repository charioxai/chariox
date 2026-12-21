import {
  turnCompletionProviderActivityTransition,
} from "@chariox/kernel-client/session-runtime-transition"

type TurnCompletionControllerOptions<TimerHandle> = {
  now: () => number
  scheduleTimer: (callback: () => void, delayMs: number) => TimerHandle
  clearTimer: (timer: TimerHandle) => void
  hasActiveTurnWork: () => boolean
  getDelayMs: (lastActivityAt: number) => number | null
  completeTurn: () => void
}

export type TurnCompletionController = {
  recordActivity(): void
  reset(): void
  confirm(): void
  confirmAndSchedule(): void
  maybeScheduleConfirmed(): void
  handleProviderActivity(active: boolean): void
  cancelPending(): void
  isConfirmed(): boolean
}

export function createTurnCompletionController<TimerHandle>(
  options: TurnCompletionControllerOptions<TimerHandle>,
): TurnCompletionController {
  let pendingTimer: TimerHandle | undefined
  let timerGeneration = 0
  let confirmed = false
  const initialNow = options.now()
  let lastActivityAt = typeof initialNow === "number" && Number.isFinite(initialNow) ? initialNow : 0

  const cancelPending = () => {
    timerGeneration += 1
    if (pendingTimer === undefined) {
      return
    }
    options.clearTimer(pendingTimer)
    pendingTimer = undefined
  }

  const scheduleCompletion = () => {
    cancelPending()
    const rawDelayMs = options.getDelayMs(lastActivityAt)
    if (rawDelayMs === null || typeof rawDelayMs !== "number" || !Number.isFinite(rawDelayMs)) {
      return
    }
    const delayMs = Math.max(0, rawDelayMs)
    const epoch = timerGeneration
    pendingTimer = options.scheduleTimer(() => {
      if (epoch !== timerGeneration) {
        return
      }
      pendingTimer = undefined
      finalizeCompletion()
    }, delayMs)
  }

  const finalizeCompletion = () => {
    cancelPending()
    if (!confirmed || options.hasActiveTurnWork()) {
      return
    }
    const rawDelayMs = options.getDelayMs(lastActivityAt)
    if (rawDelayMs === null || typeof rawDelayMs !== "number" || !Number.isFinite(rawDelayMs)) {
      return
    }
    if (rawDelayMs > 0) {
      scheduleCompletion()
      return
    }
    options.completeTurn()
    confirmed = false
  }

  const maybeScheduleConfirmed = () => {
    if (!confirmed || options.hasActiveTurnWork()) {
      return
    }
    scheduleCompletion()
  }

  return {
    recordActivity() {
      const currentNow = options.now()
      if (typeof currentNow === "number" && Number.isFinite(currentNow)) {
        lastActivityAt = currentNow
      }
      cancelPending()
    },
    reset() {
      confirmed = false
      cancelPending()
    },
    confirm() {
      confirmed = true
    },
    confirmAndSchedule() {
      confirmed = true
      maybeScheduleConfirmed()
    },
    maybeScheduleConfirmed,
    handleProviderActivity(active) {
      const transition = turnCompletionProviderActivityTransition(active)
      if (transition.shouldCancelPendingCompletion) {
        cancelPending()
        return
      }
      if (transition.shouldScheduleConfirmedCompletion) {
        maybeScheduleConfirmed()
      }
    },
    cancelPending,
    isConfirmed() {
      return confirmed
    },
  }
}
