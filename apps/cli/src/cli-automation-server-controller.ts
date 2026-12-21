import type {
  CliAutomationRequest,
  CliAutomationServer,
} from "./cli-automation.js"

export type CliAutomationServerLogger = {
  info: (message: string, fields?: Record<string, unknown>) => void
  error: (message: string, fields?: Record<string, unknown>) => void
}

export type CliAutomationServerControllerDeps = {
  socketPath: string | undefined
  handleRequest: (request: CliAutomationRequest) => Promise<unknown> | unknown
  startServer: (options: {
    socketPath: string
    handleRequest: (request: CliAutomationRequest) => Promise<unknown> | unknown
    formatError: (error: unknown) => string
    onListening?: (socketPath: string) => void
  }) => Promise<CliAutomationServer>
  stopServer: (server: CliAutomationServer, socketPath: string) => void
  formatError: (error: unknown) => string
  logger?: CliAutomationServerLogger | null
  flashFooter: (message: string, tone: "error") => void
}

export type CliAutomationServerController = {
  start(): void
  stop(): void
}

export function createCliAutomationServerController(
  deps: CliAutomationServerControllerDeps,
): CliAutomationServerController {
  let server: CliAutomationServer | null = null
  let active = false
  let generation = 0

  return {
    start() {
      const socketPath = deps.socketPath
      if (!socketPath || active) {
        return
      }
      active = true
      const startGeneration = ++generation
      void deps.startServer({
        socketPath,
        handleRequest: deps.handleRequest,
        formatError: deps.formatError,
        onListening: (listeningSocketPath) => {
          if (startGeneration !== generation || !active) {
            return
          }
          deps.logger?.info("cli automation socket listening", { socket_path: listeningSocketPath })
        },
      })
        .then((startedServer) => {
          if (startGeneration !== generation || !active) {
            deps.stopServer(startedServer, socketPath)
            return
          }
          server = startedServer
        })
        .catch((error) => {
          if (startGeneration !== generation) {
            return
          }
          active = false
          deps.logger?.error("failed to start cli automation socket", {
            socket_path: socketPath,
            error: deps.formatError(error),
          })
          deps.flashFooter(`automation socket failed: ${deps.formatError(error)}`, "error")
        })
    },

    stop() {
      const socketPath = deps.socketPath
      active = false
      generation += 1
      if (!server || !socketPath) {
        return
      }
      const activeServer = server
      server = null
      deps.stopServer(activeServer, socketPath)
    },
  }
}
