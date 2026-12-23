import { sendWithRecoveredAttachment, type RemoteAttachmentRecovery } from "./remote-attachment-recovery.js"
import { timingSafeEqual } from "node:crypto"
import { once } from "node:events"
import http, { type IncomingMessage, type ServerResponse } from "node:http"

import {
  type RuntimeProviderRun,
} from "../cli-types.js"
import { LocalIpcClient, LocalIpcError } from "../ipc.js"
import { describeCliError } from "../runtime.js"
import {
  cancelActivePromptRequest,
  nativeProviderServerRequest,
  type NativeProviderServerResponse,
  type NativeServerOperation,
  type NativeServerResult,
  submitPromptRequest,
  updateAgentProfileRequest,
} from "../ipc-requests.js"
import {
  preparePromptAttachmentsForSubmit,
} from "../prompt-attachment-transfer.js"
import { redactHiddenInstructions } from "./hidden-instructions.js"
import {
  openCodeNativePermissionChoice,
  resolveActiveOpenCodePermissionInteraction,
} from "./opencode-permission.js"
import {
  extractOpenCodeSelection,
  extractPromptAttachments,
  extractPromptText,
  type NativeProviderSelection,
  type OpenCodeModelBody,
  type OpenCodePromptBody,
  sameSelection,
} from "./opencode-prompt.js"
import { TypedMessages } from "./opencode-typed-messages.js"
import { requestNativeProviderRunLaunch } from "./provider-run-control.js"

type OpenCodeProxyDebug = (label: string, payload: unknown) => void

type OpenCodeProxyState = {
  providerSessionId: string | null
  /** The model the person chose in the client; the next prompt takes it. */
  chosenSelection: NativeProviderSelection | null
  /** The model the agent has, as far as the client knows. */
  agentSelection: NativeProviderSelection
  accountProfile: string
  /** When the kernel first said that the agent has no run; later, when the last start was asked for. */
  noRunSince: number | null
  initialModel: { providerID: string; id: string; variant?: string } | null
  typedMessages: TypedMessages
}

type OpenCodeProxyOptions = {
  /** What the client shows this proxy. The server has another one, which only its kernel knows. */
  password: string
  client: LocalIpcClient
  sessionId: string
  attachmentId: string
  recovery?: RemoteAttachmentRecovery
  agentId: string
  inlineLocalAttachments: boolean
  debug: OpenCodeProxyDebug
}

export type OpenCodeNativeProxy = {
  server: http.Server
  bindProviderRun: (run: RuntimeProviderRun) => void
}

export async function startOpenCodeProxy(options: OpenCodeProxyOptions): Promise<OpenCodeNativeProxy> {
  const state: OpenCodeProxyState = {
    providerSessionId: null,
    chosenSelection: null,
    agentSelection: {},
    accountProfile: "default",
    noRunSince: null,
    initialModel: null,
    typedMessages: new TypedMessages(),
  }
  const authorization = Buffer.from(`Basic ${Buffer.from(`opencode:${options.password}`).toString("base64")}`)
  const server = http.createServer((request, response) => {
    // Everybody on this machine can reach the port; only the client this process started knows the password.
    const shown = Buffer.from(request.headers.authorization ?? "")
    if (shown.length !== authorization.length || !timingSafeEqual(shown, authorization)) {
      sendJson(response, 401, { message: "Unauthorized" })
      return
    }
    handleProxyRequest(request, response, options, state).catch((error) => {
      options.debug("proxy_request_failed", { error: formatError(error) })
      const message = describeCliError(error)
      if (!response.headersSent) {
        // OpenCode's toast prints the status line, so the reason goes there.
        response.writeHead(502, httpReasonPhrase(message), { "content-type": "application/json" })
      }
      response.end(JSON.stringify({ message }))
    })
  })
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject)
    server.listen(0, "127.0.0.1", () => {
      server.off("error", reject)
      options.debug("proxy_listening", { agentId: options.agentId })
      resolve()
    })
  })
  return {
    server,
    bindProviderRun(run) {
      state.accountProfile = run.account_profile
      state.initialModel = openCodeModel(run)
      state.providerSessionId = run.provider_session_id ?? null
      state.agentSelection = { model: run.model, ...(run.variant ? { variant: run.variant } : {}) }
    },
  }
}

const MAX_PROXY_BODY_BYTES = 64 * 1024 * 1024

/** The address in its one plain spelling, or null if it names another host. */
function serverAddress(rawPath: string): URL | null {
  if (!rawPath.startsWith("/") || rawPath.startsWith("//")) return null
  const base = "http://opencode.invalid"
  try {
    const target = new URL(rawPath, base)
    return target.origin === base ? target : null
  } catch {
    return null
  }
}

async function handleProxyRequest(
  request: IncomingMessage,
  response: ServerResponse,
  options: OpenCodeProxyOptions,
  state: OpenCodeProxyState,
): Promise<void> {
  const method = request.method ?? "GET"
  const path = request.url ?? "/"
  const target = serverAddress(path)
  if (!target) {
    sendJson(response, 400, { message: "Invalid proxy request URL" })
    return
  }
  options.debug("request", { method, path: target.pathname })
  const session = target.pathname.match(/^\/api\/session\/([^/]+)(\/.*)?$/)
  const route = session ? `${method} ${session[2] ?? ""}` : ""
  const permissionReply = route.match(/^POST \/permission\/([^/]+)\/reply$/)
  // These belong to the kernel, and only for the conversation of this agent.
  if (session && (permissionReply || ["POST /prompt", "POST /model", "POST /agent", "POST /interrupt"].includes(route))
    && session[1] !== state.providerSessionId) {
    sendJson(response, 409, { message: "This OpenCode client belongs to another conversation." })
    return
  }
  if (route === "POST /prompt") {
    await submitNativePrompt(request, response, options, state)
    return
  }
  if (route === "POST /model") {
    const selection = extractOpenCodeSelection(await readRequestJson<OpenCodeModelBody>(request))
    if (selection) state.chosenSelection = selection
    options.debug("selection_observed", selection)
    sendEmpty(response)
    return
  }
  if (route === "POST /agent") {
    // The kernel sets OpenCode's agent from the mode of the Chariox agent.
    await readRequestBuffer(request)
    sendEmpty(response)
    return
  }
  if (route === "POST /interrupt") {
    await readRequestBuffer(request)
    await sendWithRecoveredAttachment(() => options.client.send<Record<string, unknown>>(
      cancelActivePromptRequest(options.sessionId, options.attachmentId),
    ), options.recovery)
    sendJson(response, 200, { interrupted: true })
    return
  }
  if (permissionReply) {
    // MP-11: provider replies cannot bypass kernel admission, resolve a newer
    // interaction, or turn a native Deny into the default approval choice.
    const body = await readRequestJson<Record<string, unknown>>(request).catch(() => ({}))
    const choiceId = openCodeNativePermissionChoice(body)
    if (choiceId === null) {
      sendJson(response, 400, { message: "Unknown OpenCode permission choice." })
      return
    }
    const resolved = await resolveActiveOpenCodePermissionInteraction(options.client, options.sessionId, options.agentId, choiceId, permissionReply[1]!)
    if (!resolved) {
      sendJson(response, 409, { message: "This question is no longer open in Chariox." })
      return
    }
    sendEmpty(response)
    return
  }
  if (method === "GET" && target.pathname === "/api/event") {
    await streamOpenCodeEvents(response, options, state)
    return
  }
  await proxyToOpenCode(request, response, `${target.pathname}${target.search}`, options, state, session && !session[2] && method === "GET" ? state.initialModel : null)
}

async function submitNativePrompt(
  request: IncomingMessage,
  response: ServerResponse,
  options: OpenCodeProxyOptions,
  state: OpenCodeProxyState,
): Promise<void> {
  if (!state.providerSessionId) {
    sendJson(response, 503, { message: "OpenCode is not ready yet." })
    return
  }
  const body = await readRequestJson<OpenCodePromptBody>(request)
  const text = extractPromptText(body)
  const attachments = await preparePromptAttachmentsForSubmit(extractPromptAttachments(body), {
    inlineLocalFiles: options.inlineLocalAttachments,
  })
  options.debug("prompt", { characters: text.length, attachments: attachments.length })
  const selection = state.chosenSelection
  if (selection && !sameSelection(selection, state.agentSelection)) {
    // The agent keeps it, on another machine and after a restart as well.
    await options.client.send<Record<string, unknown>>(updateAgentProfileRequest({
      sessionId: options.sessionId,
      agentId: options.agentId,
      model: selection.model ?? null,
      effort: selection.variant ?? null,
      clearEffort: !selection.variant,
    }))
    options.debug("selection_applied", selection)
    state.agentSelection = selection
  }
  // Before the kernel answers: its message can arrive earlier than the answer.
  if (typeof body.id === "string") state.typedMessages.add(body.id, text)
  try {
    await sendWithRecoveredAttachment(() => options.client.send<Record<string, unknown>>(
      submitPromptRequest(options.sessionId, options.attachmentId, options.agentId, text, attachments),
    ), options.recovery)
  } catch (error) {
    // The client removes a refused message itself.
    if (typeof body.id === "string") state.typedMessages.remove(body.id)
    throw error
  }
  sendJson(response, 200, {
    data: {
      id: typeof body.id === "string" ? body.id : "",
      sessionID: state.providerSessionId,
      time: { created: Date.now() },
      type: "user",
      payload: { text, files: [], agents: [] },
    },
  })
}

/** Everything the kernel does not decide itself. The kernel that runs the server asks it and adds its password. */
async function askServer<K extends NativeServerResult["result"]>(
  options: OpenCodeProxyOptions,
  operation: NativeServerOperation,
  expected: K,
): Promise<Extract<NativeServerResult, { result: K }>> {
  const response = await options.client.send<Record<string, unknown>>(
    nativeProviderServerRequest(options.sessionId, options.agentId, operation),
  )
  const { result } = expectVariant<NativeProviderServerResponse["NativeProviderServer"]>(response, "NativeProviderServer")
  if (result.result !== expected) throw new Error(`unexpected answer: expected ${expected}`)
  return result as Extract<NativeServerResult, { result: K }>
}

async function proxyToOpenCode(
  request: IncomingMessage,
  response: ServerResponse,
  path: string,
  options: OpenCodeProxyOptions,
  state: OpenCodeProxyState,
  sessionModel: OpenCodeProxyState["initialModel"],
): Promise<void> {
  const sent = await readRequestBuffer(request)
  const answer = await askServer(options, {
    operation: "request",
    method: request.method ?? "GET",
    path,
    ...(sent.length > 0 ? { body: JSON.parse(sent.toString("utf8")) as unknown } : {}),
  }, "response")
  let body = answer.body
  // MP-08 / MP-10 / MP-11: a new conversation has no model yet. Name the one the
  // agent was started with, so the client does not show and send OpenCode's default.
  if (sessionModel && answer.status === 200) {
    const shown = JSON.parse(body) as { data?: Record<string, unknown> }
    if (shown.data && !shown.data.model) shown.data.model = sessionModel
    body = JSON.stringify(shown)
  }
  response.writeHead(answer.status, { "content-type": "application/json" })
  response.end(redactHiddenInstructions(body))
}

/** The kernel client asks again after 5 s without an answer, so one read waits less. */
const EVENT_WAIT_MS = 4_000

/** A kernel that restarts takes up a working agent itself, so the window leaves it this long. */
const RUN_START_DELAY_MS = 5_000
const RUN_START_REPEAT_MS = 30_000

/** A restart ends the run of an idle agent. The window, which asks each second, has it started again as it was at first. */
function startRunAgain(options: OpenCodeProxyOptions, state: OpenCodeProxyState, error: unknown): void {
  if (!(error instanceof LocalIpcError) || error.code !== "native_provider_not_running") return
  const now = Date.now()
  state.noRunSince ??= now
  if (now - state.noRunSince < RUN_START_DELAY_MS) return
  state.noRunSince = now + RUN_START_REPEAT_MS - RUN_START_DELAY_MS
  requestNativeProviderRunLaunch(options.client, {
    sessionId: options.sessionId,
    agentId: options.agentId,
    provider: "opencode",
    accountProfile: state.accountProfile,
    model: state.agentSelection.model ?? "default",
    effort: state.agentSelection.variant ?? "",
    native: { providerSessionId: state.providerSessionId },
  }).then(
    (run) => options.debug("run_started_again", { run: run.id }),
    (failure: unknown) => options.debug("run_start_failed", { error: formatError(failure) }),
  )
}

async function streamOpenCodeEvents(response: ServerResponse, options: OpenCodeProxyOptions, state: OpenCodeProxyState): Promise<void> {
  const { stream_id } = await askServer(options, { operation: "open_events" }, "events_opened").catch((error: unknown) => {
    startRunAgain(options, state, error)
    throw error
  })
  state.noRunSince = null
  let closed = false
  const close = () => {
    closed = true
    askServer(options, { operation: "close_events", stream_id }, "events_closed").catch(() => {})
  }
  if (response.destroyed) return close()
  response.once("close", close)
  response.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" })
  response.flushHeaders()
  // When the events end, for whatever reason, the client connects again by itself and reads the conversation anew.
  try {
    for (let after = 0; !closed;) {
      const read = await askServer(options, { operation: "read_events", stream_id, after, wait_ms: EVENT_WAIT_MS }, "events")
      if (closed) return
      after = read.next
      for (const event of read.events) {
        const inserted = state.typedMessages.cancelCopyBefore(event, state.providerSessionId)
        if (inserted) response.write(`${inserted}\n\n`)
        response.write(`${redactHiddenInstructions(event)}\n\n`)
      }
      if (read.ended) return
      if (response.writableNeedDrain) {
        const waiting = new AbortController()
        const { signal } = waiting
        // The one that did not happen goes too.
        await Promise.race([once(response, "drain", { signal }), once(response, "close", { signal })]).finally(() => waiting.abort())
      }
    }
  } catch (error) {
    options.debug("events_failed", { error: formatError(error) })
  } finally {
    response.end()
  }
}

function openCodeModel(run: RuntimeProviderRun): OpenCodeProxyState["initialModel"] {
  const model = run.model?.trim() ?? ""
  const slash = model.indexOf("/")
  if (slash < 1 || slash === model.length - 1) return null
  return {
    providerID: model.slice(0, slash),
    id: model.slice(slash + 1),
    ...(run.variant?.trim() ? { variant: run.variant.trim() } : {}),
  }
}

function sendJson(response: ServerResponse, status: number, body: unknown): void {
  response.writeHead(status, { "content-type": "application/json" })
  response.end(JSON.stringify(body))
}

function sendEmpty(response: ServerResponse): void {
  response.writeHead(204)
  response.end()
}

async function readRequestJson<T>(request: IncomingMessage): Promise<T> {
  const body = await readRequestBuffer(request)
  if (body.length === 0) {
    return {} as T
  }
  return JSON.parse(body.toString("utf8")) as T
}

async function readRequestBuffer(request: IncomingMessage): Promise<Buffer> {
  const chunks: Buffer[] = []
  let totalBytes = 0
  for await (const chunk of request) {
    const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk)
    totalBytes += buf.byteLength
    if (totalBytes > MAX_PROXY_BODY_BYTES) {
      throw new Error(`request body exceeds maximum size of ${MAX_PROXY_BODY_BYTES} bytes`)
    }
    chunks.push(buf)
  }
  return Buffer.concat(chunks)
}

function expectVariant<T>(response: Record<string, unknown>, variant: string): T {
  if (!response || typeof response !== "object" || Array.isArray(response) || !(variant in response)) {
    throw new Error(`unexpected response variant: expected ${variant}`)
  }
  return response[variant] as T
}

function formatError(error: unknown): string {
  return error instanceof Error ? error.message : String(error)
}

/** A reason that is safe in an HTTP status line: one printable ASCII line, bounded. */
export function httpReasonPhrase(message: string): string {
  const line = message.replace(/[^\x20-\x7e]+/g, " ").replace(/\s+/g, " ").trim()
  return line.length > 0 ? line.slice(0, 240) : "Bad Gateway"
}
