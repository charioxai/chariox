export type TranscriptScrollMonitorControllerDeps<TimerHandle> = {
  intervalMs: number
  scheduleInterval: (callback: () => void, intervalMs: number) => TimerHandle
  clearInterval: (handle: TimerHandle) => void
  monitorScroll: () => void
}

export type TranscriptScrollMonitorController = {
  start(): void
  stop(): void
  tick(): void
}

export function createTranscriptScrollMonitorController<TimerHandle>(
  deps: TranscriptScrollMonitorControllerDeps<TimerHandle>,
): TranscriptScrollMonitorController {
  let timer: TimerHandle | null = null
  let generation = 0
  const intervalMs = typeof deps.intervalMs === "number" && Number.isFinite(deps.intervalMs) && deps.intervalMs > 0
    ? deps.intervalMs
    : 50

  const tick = () => {
    deps.monitorScroll()
  }

  return {
    start() {
      if (timer !== null) {
        return
      }
      const epoch = ++generation
      timer = deps.scheduleInterval(() => {
        if (timer === null || epoch !== generation) {
          return
        }
        tick()
      }, intervalMs)
    },
    stop() {
      generation += 1
      if (timer === null) {
        return
      }
      deps.clearInterval(timer)
      timer = null
    },
    tick,
  }
}
