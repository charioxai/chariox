type TerminalExitRenderer = {
  isDestroyed?: boolean
  disableKittyKeyboard: () => void
  disableStdoutInterception: () => void
  destroy: () => void
}

type TerminalExitModeStep = "kitty_keyboard" | "stdout_interception"

type TerminalExitControllerOptions = {
  renderer: TerminalExitRenderer
  sleep: (delayMs: number) => Promise<void>
  exitProcess: (exitCode: number) => never
  onRendererDestroyFailed: (error: unknown) => void
  onModeRestoreFailed?: (step: TerminalExitModeStep, error: unknown) => void
}

export type TerminalExitController = {
  restoreAndExit(exitCode: number): Promise<never>
}

export function createTerminalExitController(
  options: TerminalExitControllerOptions,
): TerminalExitController {
  return {
    async restoreAndExit(exitCode) {
      try {
        options.renderer.disableKittyKeyboard()
      } catch (error) {
        options.onModeRestoreFailed?.("kitty_keyboard", error)
      }
      try {
        options.renderer.disableStdoutInterception()
      } catch (error) {
        options.onModeRestoreFailed?.("stdout_interception", error)
      }
      try {
        if (!options.renderer.isDestroyed) {
          options.renderer.destroy()
        }
      } catch (error) {
        options.onRendererDestroyFailed(error)
      }
      await options.sleep(25)
      options.exitProcess(exitCode)
    },
  }
}
