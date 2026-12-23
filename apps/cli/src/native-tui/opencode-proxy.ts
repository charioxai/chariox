import { sendWithRecoveredAttachment, type RemoteAttachmentRecovery } from "./remote-attachment-recovery.js"
import { timingSafeEqual } from "node:crypto"
import http, { type IncomingMessage, type ServerResponse } from "node:http"
import { Readable } from "node:stream"

import {
  type RuntimeProviderRun,
} from "../cli-types.js"
import { LocalIpcClient } from "../ipc.js"
import { describeCliError } from "../runtime.js"
import {
  cancelActivePromptRequest,
  submitPromptRequest,
  updateProviderRunSelectionRequest,
} from "../ipc-requests.js"
import {
  preparePromptAttachmentsForSubmit,
} from "../prompt-attachment-transfer.js"
import { redactHiddenInstructions } from "./hidden-instructions.js"
import {
  createHiddenInstructionRedactor,
  createSseHiddenInstructionRedactor,
  requestHeadersForFetch,
} from "./opencode-event-stream.js"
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
  shouldApplyNativeSelection,
} from "./opencode-prompt.js"
import { TypedMessages } from "./opencode-typed-messages.js"
import { getNativeProviderRun } from "./provider-run-control.js"

type OpenCodeProxyDebug = (label: string, payload: unknown) => void

type OpenCodeProxyState = {
  providerRunId: string | null
  providerSessionId: string | null
  providerRunLocal: boolean
  /** The model the person chose in the client; the next prompt takes it. */
  chosenSelection: NativeProviderSelection | null
  lastNativeSelection: NativeProviderSelection | null
  initialModel: { providerID: string; id: string; variant?: string } | null
  typedMessages: TypedMessages
}

type OpenCodeProxyOptions = {
  upstreamBaseUrl: string
  /** The server's password; the client shows it to this proxy as well. */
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
    providerRunId: null,
    providerSessionId: null,
    providerRunLocal: true,
    chosenSelection: null,
    lastNativeSelection: null,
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
      state.providerRunId = run.id
      state.initialModel = openCodeModel(run)
      state.providerSessionId = run.provider_session_id ?? null
      state.providerRunLocal = run.session_id === options.sessionId
    },
  }
}

const MAX_PROXY_BODY_BYTES = 64 * 1024 * 1024

function resolveUpstreamTarget(rawPath: string, upstreamBaseUrl: string): URL | null {
  if (!rawPath.startsWith("/") || rawPath.startsWith("//")) return null
  try {
    const base = new URL(upstreamBaseUrl)
    const target = new URL(rawPath, base)
    return target.origin === base.origin ? target : null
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
  const target = resolveUpstreamTarget(path, options.upstreamBaseUrl)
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
  await proxyToOpenCode(request, response, target, state, session && !session[2] && method === "GET" ? state.initialModel : null)
}

async function submitNativePrompt(
  request: IncomingMessage,
  response: ServerResponse,
  options: OpenCodeProxyOptions,
  state: OpenCodeProxyState,
): Promise<void> {
  if (!state.providerRunId) {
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
  const run = selection && state.providerRunLocal
    ? await getNativeProviderRun(options.client, state.providerRunId)
    : null
  if (selection && run && shouldApplyNativeSelection(selection, state.lastNativeSelection, run)) {
    const updated = await updateProviderRunSelection(
      options.client,
      options.sessionId,
      state.providerRunId,
      selection,
    )
    options.debug("selection_applied", { model: updated.model, variant: updated.variant })
  }
  if (selection) state.lastNativeSelection = selection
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

async function proxyToOpenCode(
  request: IncomingMessage,
  response: ServerResponse,
  target: URL,
  state: OpenCodeProxyState,
  sessionModel: OpenCodeProxyState["initialModel"],
): Promise<void> {
  const method = request.method ?? "GET"
  const init: RequestInit = { method, headers: requestHeadersForFetch(request) }
  if (method !== "GET" && method !== "HEAD") {
    init.body = await readRequestBuffer(request) as unknown as BodyInit
  }
  // The client's end ends the upstream read as well: an event stream never ends by itself.
  const ended = new AbortController()
  response.once("close", () => ended.abort())
  const upstream = await fetch(target, { ...init, signal: ended.signal })

  response.statusCode = upstream.status
  upstream.headers.forEach((value, key) => {
    const lowerKey = key.toLowerCase()
    if (lowerKey !== "content-encoding" && lowerKey !== "content-length") {
      response.setHeader(key, value)
    }
  })
  // MP-08 / MP-10 / MP-11: a new conversation has no model yet. Name the one the
  // agent was started with, so the client does not show and send OpenCode's default.
  if (sessionModel && upstream.ok) {
    const answer = await upstream.json() as { data?: Record<string, unknown> }
    if (answer.data && !answer.data.model) answer.data.model = sessionModel
    response.end(redactHiddenInstructions(JSON.stringify(answer)))
    return
  }
  if (!upstream.body) {
    response.end()
    return
  }
  const events = upstream.headers.get("content-type")?.startsWith("text/event-stream")
  await new Promise<void>((resolve, reject) => {
    Readable.fromWeb(upstream.body as never)
      .once("error", (error) => ended.signal.aborted ? resolve() : reject(error))
      .pipe(events ? createSseHiddenInstructionRedactor((frame) => state.typedMessages.cancelCopyBefore(frame, state.providerSessionId)) : createHiddenInstructionRedactor())
      .once("end", resolve)
      .pipe(response)
  })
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

async function updateProviderRunSelection(
  client: LocalIpcClient,
  sessionId: string,
  providerRunId: string,
  selection: NativeProviderSelection,
): Promise<RuntimeProviderRun> {
  const response = await client.send<Record<string, unknown>>(
    updateProviderRunSelectionRequest(sessionId, providerRunId, {
      model: selection.model ?? null,
      variant: selection.variant ?? null,
      clearVariant: selection.variant === "",
    }),
  )
  return expectVariant<{ provider_run: RuntimeProviderRun }>(
    response,
    "ProviderRunSelectionUpdated",
  ).provider_run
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
