import { sendWithRecoveredAttachment, type RemoteAttachmentRecovery } from "./remote-attachment-recovery.js"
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
import { hiddenInstructionsStart, redactHiddenInstructionsFromJson } from "./hidden-instructions.js"
import {
  createHiddenInstructionRedactor,
  createSseHiddenInstructionRedactor,
  proxyOpenCodeEventsForNativeTui,
  requestHeadersForFetch,
} from "./opencode-event-stream.js"
import {
  openCodeNativePermissionChoice,
  resolveActiveOpenCodePermissionInteraction,
} from "./opencode-permission.js"
import {
  compactSelection,
  extractOpenCodeSelection,
  extractPromptAttachments,
  extractPromptText,
  type NativeProviderSelection,
  type OpenCodePromptBody,
  shouldApplyNativeSelection,
} from "./opencode-prompt.js"
import { getNativeProviderRun } from "./provider-run-control.js"

type OpenCodeProxyDebug = (label: string, payload: unknown) => void

type OpenCodeProxyState = {
  providerRunId: string | null
  providerSessionId: string | null
  providerRunLocal: boolean
  lastNativeSelection: NativeProviderSelection | null
  initialModel: string | null
}

type OpenCodeProxyOptions = {
  upstreamBaseUrl: string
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
    lastNativeSelection: null,
    initialModel: null,
  }
  const server = http.createServer((request, response) => {
    handleProxyRequest(request, response, options, state).catch((error) => {
      options.debug("proxy_request_failed", { error: formatError(error) })
      const message = describeCliError(error)
      if (!response.headersSent) {
        // OpenCode's toast prints the status line, so the reason goes there.
        response.writeHead(502, httpReasonPhrase(message), { "content-type": "application/json" })
      }
      response.end(JSON.stringify({ error: message }))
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
      state.initialModel = run.model?.trim() || null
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
    response.writeHead(400, { "content-type": "application/json" })
    response.end(JSON.stringify({ error: "Invalid proxy request URL" }))
    return
  }
  const isKernelRequest = request.headers["x-chariox-provider-client"] === "kernel"
  options.debug("request", { method, path })
  const promptMatch = method === "POST" ? path.match(/^\/session\/([^/]+)\/(?:message|prompt_async)(?:\?.*)?$/) : null
  if (promptMatch && isKernelRequest) {
    await proxyToOpenCode(request, response, target, options.debug, false)
    return
  }
  if (promptMatch) {
    if (!state.providerRunId) {
      response.writeHead(503, { "content-type": "application/json" })
      response.end(JSON.stringify({ error: "OpenCode provider run is not bound yet" }))
      return
    }
    const body = await readRequestJson<OpenCodePromptBody>(request)
    options.debug(path.includes("/prompt_async") ? "prompt_async" : "message", body)
    const prompt = extractPromptText(body)
    const attachments = await preparePromptAttachmentsForSubmit(extractPromptAttachments(body), {
      inlineLocalFiles: options.inlineLocalAttachments,
    })
    if (attachments.length > 0) {
      options.debug("native_prompt_attachments_observed", {
        path,
        attachmentCount: attachments.length,
      })
    }
    const selection = extractOpenCodeSelection(body)
    if (selection) {
      options.debug("selection_observed", selection)
    }
    const run = state.providerRunLocal
      ? await getNativeProviderRun(options.client, state.providerRunId)
      : null
    if (selection && run && shouldApplyNativeSelection(selection, state.lastNativeSelection, run)) {
      const updated = await updateProviderRunSelection(
        options.client,
        options.sessionId,
        state.providerRunId,
        selection,
      )
      options.debug("selection_applied", {
        model: updated.model,
        variant: updated.variant,
      })
    } else if (selection && run) {
      options.debug("selection_ignored_as_stale", {
        incoming: selection,
        current: {
          model: run.model,
          variant: run.variant,
        },
      })
    } else if (selection) {
      options.debug("selection_observed_on_remote_run", {
        model: selection.model,
        variant: selection.variant,
      })
    }
    if (selection?.model || selection?.variant) {
      state.lastNativeSelection = compactSelection(selection)
    }
    await sendWithRecoveredAttachment(() => options.client.send<Record<string, unknown>>(
      submitPromptRequest(options.sessionId, options.attachmentId, options.agentId, prompt, attachments),
    ), options.recovery)
    response.writeHead(204, { "content-length": "0" })
    response.end()
    return
  }

  const abortMatch = method === "POST" ? path.match(/^\/session\/([^/]+)\/abort(?:\?.*)?$/) : null
  if (abortMatch && !isKernelRequest) {
    await sendWithRecoveredAttachment(() => options.client.send<Record<string, unknown>>(
      cancelActivePromptRequest(options.sessionId, options.attachmentId),
    ), options.recovery)
    response.writeHead(204, { "content-length": "0" })
    response.end()
    return
  }

  const permissionReply = method === "POST" ? path.match(/^\/permission\/([^/?]+)\/reply(?:\?.*)?$/) : null
  const legacyPermissionReply = method === "POST" ? path.match(/^\/session\/([^/?]+)\/permissions\/([^/?]+)(?:\?.*)?$/) : null
  const v2PermissionReply = method === "POST" ? path.match(/^\/api\/session\/([^/?]+)\/permission\/([^/?]+)\/reply(?:\?.*)?$/) : null
  const scopedPermissionReply = legacyPermissionReply ?? v2PermissionReply
  if (!isKernelRequest && (permissionReply || scopedPermissionReply)) {
    // MP-11: provider replies cannot bypass kernel admission, resolve a newer
    // interaction, or turn a native Deny into the default approval choice.
    if (scopedPermissionReply && scopedPermissionReply[1] !== state.providerSessionId) {
      response.writeHead(409, { "content-type": "application/json" })
      response.end(JSON.stringify({ error: "OpenCode permission response targets another provider session." }))
      return
    }
    const body = await readRequestJson<Record<string, unknown>>(request).catch(() => ({}))
    const choiceId = openCodeNativePermissionChoice(body)
    if (choiceId === null) {
      response.writeHead(400, { "content-type": "application/json" })
      response.end(JSON.stringify({ error: "Unknown OpenCode permission choice." }))
      return
    }
    const requestId = permissionReply?.[1] ?? scopedPermissionReply![2]!
    const resolved = await resolveActiveOpenCodePermissionInteraction(options.client, options.sessionId, options.agentId, choiceId, requestId)
    if (!resolved) {
      response.writeHead(409, { "content-type": "application/json" })
      response.end(JSON.stringify({
        error: "No active Chariox permission interaction is available for this OpenCode native TUI response.",
      }))
      return
    }
    response.writeHead(204, { "content-length": "0" })
    response.end()
    return
  }

  if (!isKernelRequest && method === "GET" && target.pathname === "/event") {
    await proxyOpenCodeEventsForNativeTui(request, response, options.upstreamBaseUrl, state, options.debug)
    return
  }

  await proxyToOpenCode(request, response, target, options.debug, !isKernelRequest, state.initialModel)
}

async function proxyToOpenCode(
  request: IncomingMessage,
  response: ServerResponse,
  target: URL,
  debug: OpenCodeProxyDebug,
  redactForNativeTui = false,
  initialModel: string | null = null,
): Promise<void> {
  const method = request.method ?? "GET"
  const headers = requestHeadersForFetch(request)
  const init: RequestInit = {
    method,
    headers,
  }
  if (method !== "GET" && method !== "HEAD") {
    const body = await readRequestBuffer(request)
    if (body.includes(hiddenInstructionsStart)) {
      debug("hidden_instructions_forwarded", { method, path: request.url ?? "/" })
    }
    if (body.includes("\"system\"")) {
      debug("system_context_forwarded", { method, path: request.url ?? "/" })
    }
    if (body.includes("\"type\":\"file\"") || body.includes("\"type\": \"file\"")) {
      debug("attachments_forwarded", { method, path: request.url ?? "/" })
    }
    init.body = body as unknown as BodyInit
  }
  const upstream = await fetch(target, init)

  response.statusCode = upstream.status
  upstream.headers.forEach((value, key) => {
    const lowerKey = key.toLowerCase()
    if (lowerKey !== "content-encoding" && lowerKey !== "content-length") {
      response.setHeader(key, value)
    }
  })
  // MP-08 / MP-10 / MP-11: Official attach has no model flag. Seed its
  // configuration from the admitted run so the first prompt cannot replace
  // an explicit launch model with the provider's unrelated default.
  if (redactForNativeTui && initialModel && method === "GET" && target.pathname === "/config" && upstream.ok) {
    const parsedConfig = await upstream.json() as unknown
    const config = parsedConfig && typeof parsedConfig === "object" && !Array.isArray(parsedConfig)
      ? parsedConfig as Record<string, unknown>
      : {}
    response.end(JSON.stringify(redactHiddenInstructionsFromJson({ ...config, model: initialModel })))
    return
  }
  if (!upstream.body) {
    response.end()
    return
  }
  await new Promise<void>((resolve, reject) => {
    const stream = Readable.fromWeb(upstream.body as never)
    const readable = redactForNativeTui
      ? stream.pipe(target.pathname === "/event"
        ? createSseHiddenInstructionRedactor()
        : createHiddenInstructionRedactor())
      : stream
    readable
      .once("error", reject)
      .once("end", resolve)
      .pipe(response)
  })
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
