export type RoomListPromptBootstrapResult = "bootstrapped" | "handled" | "unhandled"

export type RoomListPromptBootstrapControllerDeps = {
  isAttached: () => boolean
  isSessionSelecting?: () => boolean
  startSessionFromRoomListDefaults?: () => Promise<unknown>
  flashFooter: (message: string, tone: "info" | "error") => void
  formatError?: (error: unknown) => string
  warn?: (message: string, fields: Record<string, unknown>) => void
}

export type RoomListPromptBootstrapController = {
  bootstrap(): Promise<RoomListPromptBootstrapResult>
}

export function createRoomListPromptBootstrapController(
  deps: RoomListPromptBootstrapControllerDeps,
): RoomListPromptBootstrapController {
  const formatError = deps.formatError ?? ((error: unknown) => error instanceof Error ? error.message : String(error))
  let inFlight: Promise<RoomListPromptBootstrapResult> | null = null

  return {
    async bootstrap() {
      if (deps.isAttached()) {
        return "unhandled"
      }
      if (!deps.startSessionFromRoomListDefaults) {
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

      inFlight = deps.startSessionFromRoomListDefaults()
        .then(result => result === false ? "handled" as const : "bootstrapped" as const)
        .catch((error) => {
          deps.warn?.("room-list prompt bootstrap failed", { error: formatError(error) })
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
