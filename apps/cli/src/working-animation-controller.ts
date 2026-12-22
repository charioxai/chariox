export type WorkingAnimationControllerDeps<TimerHandle> = {
  intervalMs: number
  scheduleInterval: (callback: () => void, intervalMs: number) => TimerHandle
  clearInterval: (handle: TimerHandle) => void
  incrementFrame: () => void
  sessionStatusMode: () => string
  hasWaitingDeadline?: () => boolean
  hasGoalClock?: () => boolean
  splitAgentResponseMode: () => boolean
  updateSessionChrome: () => void
  renderSplitPaneFooters: () => void
}

export type WorkingAnimationController = {
  start(): void
  stop(): void
  tick(): void
}

export function createWorkingAnimationController<TimerHandle>(
  deps: WorkingAnimationControllerDeps<TimerHandle>,
): WorkingAnimationController {
  const intervalMs = Number.isFinite(deps.intervalMs) && deps.intervalMs > 0 ? deps.intervalMs : 120
  let timer: TimerHandle | null = null
  let generation = 0

  let deadlineElapsedMs = 0
  const tick = () => {
    deadlineElapsedMs += intervalMs
    const countdownDue = Boolean(deps.hasWaitingDeadline?.()) && deadlineElapsedMs >= 1000
    if (countdownDue) deadlineElapsedMs = 0
    deps.incrementFrame()
    if (deps.sessionStatusMode() === "working" || countdownDue || deps.hasGoalClock?.()) {
      deps.updateSessionChrome()
    }
    if (deps.splitAgentResponseMode()) {
      deps.renderSplitPaneFooters()
    }
  }

  return {
    start() {
      if (timer !== null) {
        return
      }
      const activeGeneration = ++generation
      timer = deps.scheduleInterval(() => {
        if (activeGeneration !== generation) {
          return
        }
        tick()
      }, intervalMs)
    },
    stop() {
      if (timer === null) {
        return
      }
      generation += 1
      deadlineElapsedMs = 0
      deps.clearInterval(timer)
      timer = null
    },
    tick,
  }
}
