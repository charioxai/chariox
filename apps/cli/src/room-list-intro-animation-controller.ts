import { nextRoomListIntroStep } from "./background-effects.js"
import type { RoomListState } from "./room-list-types.js"

export type RoomListIntroAnimationControllerDeps<TimerHandle> = {
  intervalMs: number
  scheduleInterval: (callback: () => void, intervalMs: number) => TimerHandle
  clearInterval: (handle: TimerHandle) => void
  isAttached: () => boolean
  getRoomListState: () => RoomListState
  setRoomListState: (state: RoomListState) => void
  rebuildTranscript: () => void
}

export type RoomListIntroAnimationController = {
  start(): void
  stop(): void
  tick(): void
}

export function createRoomListIntroAnimationController<TimerHandle>(
  deps: RoomListIntroAnimationControllerDeps<TimerHandle>,
): RoomListIntroAnimationController {
  let timer: TimerHandle | null = null

  const tick = () => {
    const state = deps.getRoomListState()
    const nextIntroStep = nextRoomListIntroStep(deps.isAttached(), state.introStep)
    if (nextIntroStep === null) {
      return
    }
    deps.setRoomListState({
      ...state,
      introStep: nextIntroStep,
    })
    deps.rebuildTranscript()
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
