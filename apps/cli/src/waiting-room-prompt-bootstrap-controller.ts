type PromptBootstrapResult = "bootstrapped" | "handled" | "unhandled"

export type WaitingRoomPromptBootstrapResult = PromptBootstrapResult

export type WaitingRoomPromptBootstrapControllerDeps = {
  isAttached: () => boolean
  isSessionSelecting?: () => boolean
  startSessionFromWaitingRoomDefaults?: () => Promise<unknown>
  flashFooter: (message: string, tone: "info" | "error") => void
  formatError?: (error: unknown) => string
  warn?: (message: string, fields: Record<string, unknown>) => void
}

export type WaitingRoomPromptBootstrapController = {
  bootstrap(): Promise<PromptBootstrapResult>
}

export function createWaitingRoomPromptBootstrapController(
  deps: WaitingRoomPromptBootstrapControllerDeps,
): WaitingRoomPromptBootstrapController {
  const formatError = deps.formatError ?? ((error: unknown) => error instanceof Error ? error.message : String(error))
  let inFlight: Promise<PromptBootstrapResult> | null = null

  return {
    async bootstrap() {
      if (deps.isAttached()) {
        return "unhandled"
      }
      const startSession = deps.startSessionFromWaitingRoomDefaults
      if (!startSession) {
        return "unhandled"
      }
      if (deps.isSessionSelecting?.()) {
        deps.flashFooter("opening session", "info")
        return "handled"
      }
      if (inFlight) {
        deps.flashFooter("starting session", "info")
        return "handled"
      }

      inFlight = startSession()
        .then(result => result === false ? "handled" as const : "bootstrapped" as const)
        .catch((error) => {
          deps.warn?.("room list prompt bootstrap failed", { error: formatError(error) })
          deps.flashFooter(formatError(error), "error")
          return "handled" as const
        })
        .finally(() => {
          inFlight = null
        })
      return await inFlight
    },
  }
}
