export type TerminalResizeControllerDeps = {
  isAttached: () => boolean
  sessionId: () => string
  resizeSession: (sessionId: string) => Promise<unknown> | unknown
  /** The room list is drawn to the terminal width at build time. */
  rebuildRoomList: () => void
}

export function createTerminalResizeController(
  deps: TerminalResizeControllerDeps,
) {
  return {
    handleResize() {
      if (!deps.isAttached()) {
        deps.rebuildRoomList()
        return false
      }
      void deps.resizeSession(deps.sessionId())
      return true
    },
  }
}
