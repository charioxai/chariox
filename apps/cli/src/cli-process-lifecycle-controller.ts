export type CliProcessLifecycleControllerDeps = {
  handleSigint: () => void
  startAutomationServer: () => void
  stopAutomationServer: () => void
  onSigint: (handler: () => void) => void
  offSigint: (handler: () => void) => void
  clearTerminalOutputRecordTimer: () => void
}

export function createCliProcessLifecycleController(
  deps: CliProcessLifecycleControllerDeps,
) {
  let started = false

  return {
    start() {
      if (started) {
        return
      }
      deps.startAutomationServer()
      try {
        deps.onSigint(deps.handleSigint)
      } catch (error) {
        deps.stopAutomationServer()
        throw error
      }
      started = true
    },
    stop() {
      if (!started) {
        return
      }
      started = false
      try {
        deps.offSigint(deps.handleSigint)
      } finally {
        try {
          deps.stopAutomationServer()
        } finally {
          deps.clearTerminalOutputRecordTimer()
        }
      }
    },
  }
}
