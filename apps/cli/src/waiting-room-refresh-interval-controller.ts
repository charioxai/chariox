type RefreshIntervalControllerDeps<TimerHandle> = {
  intervalMs: number
  scheduleInterval: (callback: () => void, intervalMs: number) => TimerHandle
  clearInterval: (handle: TimerHandle) => void
  refreshWaitingRoomData: () => Promise<void> | void
}

type RefreshIntervalController = {
  start(): void
  stop(): void
  tick(): void
}

export type WaitingRoomRefreshIntervalControllerDeps<TimerHandle> = RefreshIntervalControllerDeps<TimerHandle>
export type WaitingRoomRefreshIntervalController = RefreshIntervalController

export function createWaitingRoomRefreshIntervalController<TimerHandle>(
  deps: RefreshIntervalControllerDeps<TimerHandle>,
): RefreshIntervalController {
  let timer: TimerHandle | null = null

  const tick = () => {
    void deps.refreshWaitingRoomData()
  }

  return {
    start() {
      if (timer !== null) {
        return
      }
      timer = deps.scheduleInterval(tick, deps.intervalMs)
    },
    stop() {
      if (timer === null) {
        return
      }
      deps.clearInterval(timer)
      timer = null
    },
    tick,
  }
}
