import { createServer, type Server as NetServer, type Socket as NetSocket } from "node:net"
import { unlink } from "node:fs/promises"

export type CliAutomationRequest = {
  id?: unknown
  action?: unknown
  attachments?: unknown
  command?: unknown
  prompt?: unknown
  screen?: unknown
  choiceIndex?: unknown
  delta?: unknown
  interactionId?: unknown
  reply?: unknown
  editing?: unknown
  daemonDisconnected?: unknown
  sessionId?: unknown
  statusLine?: unknown
  intervalMs?: unknown
  timeoutMs?: unknown
  selectedWorkflowAlias?: unknown
  shellEntryCount?: unknown
  workflowAlias?: unknown
  entryId?: unknown
  turnId?: unknown
  agentId?: unknown
  collapsed?: unknown
  promptId?: unknown
  queuedPromptAction?: unknown
  externalSessionId?: unknown
  externalSessionIndex?: unknown
  machineRef?: unknown
  kernelRef?: unknown
  focus?: unknown
  providerId?: unknown
  modelId?: unknown
  effort?: unknown
  projectSelectionId?: unknown
  showArchivedProjects?: unknown
  projectId?: unknown
  projectName?: unknown
  projectAction?: unknown
}

export type CliAutomationResponse = {
  id: string | number | null
  ok: boolean
  data?: unknown
  error?: string
}

export type CliAutomationSnapshot = {
  [key: string]: unknown
  attachmentId?: unknown
  screen?: unknown
  daemonDisconnected?: unknown
  statusLine?: unknown
  session?: Record<string, unknown> & { id?: unknown }
  selectedWorkflow?: (Record<string, unknown> & { alias?: unknown }) | null
  workflows?: Array<Record<string, unknown> & { alias?: unknown }>
  interactions?: Array<Record<string, unknown> & { id?: unknown; agentId?: unknown }>
  shell?: Record<string, unknown> & { entries?: unknown[] }
  transcript?: Record<string, unknown> & { entries?: unknown[] }
  agentPanes?: Record<string, Array<Record<string, unknown>>>
  queuedPromptStrips?: Record<string, {
    selectedIndex?: unknown
    items?: Array<Record<string, unknown>>
  }>
}

export type CliAutomationServer = NetServer

type StartCliAutomationServerOptions = {
  socketPath: string
  handleRequest: (request: CliAutomationRequest) => Promise<unknown> | unknown
  formatError: (error: unknown) => string
  onListening?: (socketPath: string) => void
}

const MAX_AUTOMATION_LINE_BYTES = 4 * 1024 * 1024

export function automationSnapshotMatches(
  snapshot: CliAutomationSnapshot,
  request: CliAutomationRequest,
): boolean {
  if (typeof request.screen === "string" && snapshot.screen !== request.screen) {
    return false
  }
  if (typeof request.daemonDisconnected === "boolean" && snapshot.daemonDisconnected !== request.daemonDisconnected) {
    return false
  }
  if (typeof request.sessionId === "string" && snapshot.session?.id !== request.sessionId) {
    return false
  }
  if (typeof request.statusLine === "string" && snapshot.statusLine !== request.statusLine) {
    return false
  }
  if (typeof request.selectedWorkflowAlias === "string" && snapshot.selectedWorkflow?.alias !== request.selectedWorkflowAlias) {
    return false
  }
  if (typeof request.workflowAlias === "string" && !(snapshot.workflows ?? []).some((workflow) => workflow.alias === request.workflowAlias)) {
    return false
  }
  if (typeof request.shellEntryCount === "number") {
    if (!Number.isFinite(request.shellEntryCount) || (snapshot.shell?.entries?.length ?? 0) < request.shellEntryCount) {
      return false
    }
  }
  return true
}

export async function startCliAutomationServer({
  socketPath,
  handleRequest,
  formatError,
  onListening,
}: StartCliAutomationServerOptions): Promise<CliAutomationServer> {
  await unlink(socketPath).catch((error: NodeJS.ErrnoException) => {
    if (error.code !== "ENOENT") {
      throw error
    }
  })
  const server = createServer((socket) => {
    socket.setEncoding("utf8")
    socket.on("error", () => {
      socket.destroy()
    })
    let buffer = ""
    socket.on("data", (chunk) => {
      buffer += chunk
      if (Buffer.byteLength(buffer, "utf8") > MAX_AUTOMATION_LINE_BYTES) {
        buffer = ""
        sendAutomationResponse(socket, {
          id: null,
          ok: false,
          error: `automation request exceeds maximum line size of ${MAX_AUTOMATION_LINE_BYTES} bytes`,
        })
        socket.destroy()
        return
      }
      while (buffer.includes("\n")) {
        const newlineIndex = buffer.indexOf("\n")
        const line = buffer.slice(0, newlineIndex).trim()
        buffer = buffer.slice(newlineIndex + 1)
        if (!line) {
          continue
        }
        dispatchAutomationLine(socket, line, handleRequest, formatError)
      }
    })
  })
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject)
    server.listen(socketPath, () => {
      server.off("error", reject)
      resolve()
    })
  })
  onListening?.(socketPath)
  return server
}

export function stopCliAutomationServer(server: CliAutomationServer, socketPath: string): void {
  server.close()
  void unlink(socketPath).catch(() => {})
}

function dispatchAutomationLine(
  socket: NetSocket,
  line: string,
  handleRequest: (request: CliAutomationRequest) => Promise<unknown> | unknown,
  formatError: (error: unknown) => string,
): void {
  let parsed: unknown
  try {
    parsed = JSON.parse(line)
  } catch (error) {
    sendAutomationResponse(socket, {
      id: null,
      ok: false,
      error: `invalid JSON automation request: ${formatError(error)}`,
    })
    return
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    sendAutomationResponse(socket, {
      id: null,
      ok: false,
      error: "automation request must be a JSON object",
    })
    return
  }
  const request = parsed as CliAutomationRequest
  const rawId = Object.hasOwn(request, "id") ? request.id : undefined
  const id = typeof rawId === "string" || (typeof rawId === "number" && Number.isFinite(rawId)) ? rawId : null
  void Promise.resolve(handleRequest(request))
    .then((data) => sendAutomationResponse(socket, { id, ok: true, data }))
    .catch((error) => sendAutomationResponse(socket, { id, ok: false, error: formatError(error) }))
}

function sendAutomationResponse(socket: NetSocket, response: CliAutomationResponse): void {
  if (socket.destroyed || !socket.writable) return
  socket.write(`${JSON.stringify(response)}\n`)
}
