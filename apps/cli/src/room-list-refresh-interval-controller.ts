export type RoomListRefreshIntervalControllerDeps<TimerHandle> = {
  intervalMs: number
  scheduleInterval: (callback: () => void, intervalMs: number) => TimerHandle
  clearInterval: (handle: TimerHandle) => void
  refreshRoomListData: () => Promise<void> | void
}

export type RoomListRefreshIntervalController = {
  start(): void
  stop(): void
  tick(): void
}

export function createRoomListRefreshIntervalController<TimerHandle>(
  deps: RoomListRefreshIntervalControllerDeps<TimerHandle>,
): RoomListRefreshIntervalController {
  let timer: TimerHandle | null = null

  const tick = () => {
    void deps.refreshRoomListData()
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
