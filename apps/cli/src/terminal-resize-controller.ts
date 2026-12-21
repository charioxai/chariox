export type TerminalResizeControllerDeps = {
  isAttached: () => boolean
  sessionId: () => string
  resizeSession: (sessionId: string) => Promise<unknown> | unknown
  /** The waiting room is drawn to the terminal width at build time. */
  rebuildWaitingRoom: () => void
}

export function createTerminalResizeController(
  deps: TerminalResizeControllerDeps,
) {
  return {
    handleResize() {
      if (!deps.isAttached()) {
        deps.rebuildWaitingRoom()
        return false
      }
      const sessionId = deps.sessionId()
      if (typeof sessionId !== "string" || !sessionId.trim()) {
        return false
      }
      try {
        void Promise.resolve(deps.resizeSession(sessionId)).catch(() => undefined)
      } catch (_err) {
        // Resize errors are best-effort; caller retries on next layout change.
      }
      return true
    },
  }
}
