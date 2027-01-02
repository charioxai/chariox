// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import Fastify from "fastify"
import type { FastifyReply, FastifyRequest } from "fastify"
import { timingSafeEqual } from "node:crypto"
import { readFile, readdir } from "node:fs/promises"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"
import { gunzipSync } from "node:zlib"
import type { ServerResponse } from "node:http"
import { AgentTriggerClient } from "./agent-trigger-client.js"
import { installRawBodyParsers } from "./publication-raw-body-parsers.js"
import { agentTriggerPage, agentTriggerErrorPage } from "./agent-trigger-page.js"
import { foreignRequestReason } from "./agent-trigger-origin-guard.js"
import { asksIfDeclared, asksSomething, isPrefetch } from "./start-rule.js"
import { declaresLinkOrigin, invocationPath, invokeHttpTrigger, sendPageMessage, visitorCookie, visitorOfCookies, type HttpTriggerKernel, type HttpTriggerResponse } from "./agent-trigger-http.js"

const KEY_NEEDED = "This address needs its key"
const KEY_HINT = "Copy the full address from the agent's trigger in Chariox."

export function loopbackHost(value: string): string {
  if (value !== "127.0.0.1" && value !== "::1") throw Error("agent HTTP triggers bind to loopback only")
  return value
}

/** While an answer is being written, a page is read this often at most. */
const PAGE_READ_MS = 250
const visitorOf = (request: FastifyRequest) => visitorOfCookies(request.headers.cookie)

const EMBEDDED_ASSETS_GLOBAL = "__charioxEmbeddedAgentTriggerAssetsGzBase64"

async function loadAgentTriggerAssets(assetRoot: string): Promise<Map<string, Buffer>> {
  const assets = new Map<string, Buffer>()
  async function readAssets(path: string, prefix = "") {
    for (const file of await readdir(path, { withFileTypes: true })) {
      const name = prefix + file.name
      if (file.isDirectory()) await readAssets(join(path, file.name), name + "/")
      else assets.set(name, await readFile(join(path, file.name)))
    }
  }
  try {
    await readAssets(assetRoot)
    return assets
  } catch (error) {
    const code = error && typeof error === "object" && "code" in error ? (error as { code?: unknown }).code : undefined
    const holder = globalThis as Record<string, unknown>
    const embedded = holder[EMBEDDED_ASSETS_GLOBAL]
    if (code !== "ENOENT" || typeof embedded !== "string" || !embedded) throw error
    const parsed = JSON.parse(gunzipSync(Buffer.from(embedded, "base64")).toString("utf8")) as Record<string, string>
    for (const [name, content] of Object.entries(parsed)) {
      assets.set(name, Buffer.from(content, "base64"))
    }
    delete holder[EMBEDDED_ASSETS_GLOBAL]
    return assets
  }
}

export async function buildAgentTriggerServer(client: Pick<AgentTriggerClient, "triggerId" | "ingress" | "open" | "options" | "subscribe" | "invoke" | "reply" | "resend" | "conversation" | "picture" | "onChange" | "close">, host: string, options: { base?: string; localOriginGuard?: boolean; csrfToken?: string } = {}) {
  loopbackHost(host)
  const ingress = await client.ingress()
  const base = options.base ?? `/${ingress}/`
  const app = Fastify({ bodyLimit: 65_536, logger: false })
  installRawBodyParsers(app)
  const assetRoot = join(dirname(fileURLToPath(import.meta.url)), "agent-trigger-assets")
  const assets = await loadAgentTriggerAssets(assetRoot)
  // Every page gets a read of its own: the kernel gives it that visitor's requests and answers, and only a changed page is sent.
  type Viewer = { response: ServerResponse; visitor: string | undefined; sent: string; working: boolean; blocked: boolean; pending: boolean; reading: boolean; timer?: ReturnType<typeof setTimeout> }
  const viewers = new Set<Viewer>()
  const write = (viewer: Viewer, event: string) => {
    if (viewer.sent === event || viewer.response.destroyed || viewer.response.writableEnded) return
    viewer.sent = event
    if (viewer.response.write(event)) return
    viewer.blocked = true
    viewer.response.once("drain", () => { viewer.blocked = false; if (viewer.pending) schedule(viewer) })
  }
  const read = async (viewer: Viewer) => {
    viewer.pending = false
    viewer.reading = true
    try {
      const conversation = await client.conversation(viewer.visitor)
      viewer.working = conversation.activity !== "idle"
      write(viewer, `event: conversation\ndata: ${JSON.stringify(conversation)}\n\n`)
    } catch { write(viewer, "event: offline\ndata: {}\n\n") } finally {
      viewer.reading = false
      if (viewer.pending) schedule(viewer)
    }
  }
  const schedule = (viewer: Viewer) => {
    viewer.pending = true
    if (viewer.reading || viewer.blocked || viewer.timer || !viewers.has(viewer)) return
    viewer.timer = setTimeout(() => { delete viewer.timer; if (viewers.has(viewer)) void read(viewer) }, PAGE_READ_MS)
  }
  // A piece of an answer changes only the page of a visitor who waits for one.
  const unsubscribe = client.onChange(output => { for (const viewer of viewers) if (!output || viewer.working) schedule(viewer) })
  let tokens = 3, lastRefill = performance.now()
  const admit = () => {
    const now = performance.now()
    tokens = Math.min(3, tokens + (now - lastRefill) * 6 / 60_000)
    lastRefill = now
    if (tokens < 1) return false
    tokens--
    return true
  }
  const limit = { admit, refund: () => { tokens = Math.min(3, tokens + 1) } }
  const failure = (request: FastifyRequest, reply: FastifyReply, status: number, error: string, hint?: string) => {
    reply.code(status).header("Cache-Control", "no-store")
    if (String(request.headers.accept).includes("text/html")) return reply.type("text/html; charset=utf-8").send(agentTriggerErrorPage(error, base, hint))
    return { error }
  }
  const kernel: HttpTriggerKernel = { options: () => client.options(), invoke: (input, http, visitor) => client.invoke(input, http, visitor), reply: (id, visitor) => client.reply(id, visitor) }
  const remember = (request: FastifyRequest, reply: FastifyReply, visitor: string | undefined) => {
    if (visitor && visitor !== visitorOf(request)) reply.header("Set-Cookie", visitorCookie(visitor, base))
  }
  const respond = (request: FastifyRequest, reply: FastifyReply, result: HttpTriggerResponse) => {
    remember(request, reply, result.visitor)
    if (result.status >= 400) {
      for (const [name, value] of Object.entries(result.headers)) reply.header(name, value)
      return failure(request, reply, result.status, (result.body as { error: string }).error)
    }
    reply.code(result.status)
    for (const [name, value] of Object.entries(result.headers)) reply.header(name, value)
    return reply.send(result.body)
  }
  // The route, methods and parser are the trigger's; the rate limit is this gateway's.
  const invoke = async (request: FastifyRequest, reply: FastifyReply) => {
    const url = new URL(request.url, "http://127.0.0.1")
    const raw = Buffer.from((request.raw as { charioxRawBody?: string }).charioxRawBody ?? "", "utf8")
    return respond(request, reply, await invokeHttpTrigger({ method: request.method, path: url.pathname.slice(base.length - 1), search: url.search,
      query: request.query as Record<string, unknown>, headers: request.headers, body: request.body ?? null, raw,
      contentType: String(request.headers["content-type"] ?? "text/plain"), visitor: visitorOf(request) }, kernel, base, limit))
  }
  // Every program and every account of this computer reaches the port; only the owner is told the key in the address.
  const address = Buffer.from(base.slice(0, -1)), readiness = `/${client.triggerId}/health`
  const hasKey = (request: FastifyRequest) => {
    const path = request.url.split("?")[0]!, shown = Buffer.from(path.slice(0, address.length))
    return shown.length === address.length && timingSafeEqual(shown, address) && ["", "/"].includes(path.charAt(address.length))
  }
  app.addHook("onRequest", async (request, reply) => {
    if (request.url === readiness || hasKey(request)) return
    // Before every other answer, and without the address: a refusal must not tell the key.
    reply.code(401).header("Cache-Control", "no-store")
    if (String(request.headers.accept).includes("text/html")) return reply.type("text/html; charset=utf-8").send(agentTriggerErrorPage(KEY_NEEDED, null, KEY_HINT))
    return reply.send({ error: `${KEY_NEEDED}. ${KEY_HINT}` })
  })
  app.addHook("onRequest", async (request, reply) => {
    const reason = options.localOriginGuard === false ? null : foreignRequestReason(request, base)
    if (!reason) return
    const refusal = failure(request, reply, 403, reason, "Another website sent this request. Open this address in your browser on this computer.")
    return refusal === reply ? reply : reply.send(refusal)
  })
  // For the kernel that started this gateway. It asks by the trigger's id, which is no secret.
  app.get(readiness, async () => ({ trigger_id: client.triggerId }))
  app.get(base + "assets/*", async (request, reply) => {
    const name = (request.params as { "*": string })["*"]
    const bytes = assets.get(name)
    if (!bytes) return reply.code(404).send({ error: "not found" })
    const type = name.endsWith(".css") ? "text/css" : name.endsWith(".woff2") ? "font/woff2" : name.endsWith(".woff") ? "font/woff" : name.endsWith(".ttf") ? "font/ttf" : "text/javascript"
    return reply.type(type).send(bytes)
  })
  const viewer = async (request: FastifyRequest, reply: FastifyReply) => {
    const visitor = request.method === "HEAD" ? undefined : await client.open(visitorOf(request))
    const conversation = await client.conversation(visitor)
    remember(request, reply, visitor)
    if (!conversation.online) reply.header("Retry-After", "5")
    reply.code(!conversation.enabled ? 403 : !conversation.online ? 503 : 200).header("Cache-Control", "no-store").type("text/html; charset=utf-8")
    return agentTriggerPage(conversation, base, options.csrfToken)
  }
  const every = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"]
  const path = invocationPath((await client.options()).options)
  // The page lives at the base; a request that asks something there, or any request at another route, is a firing.
  app.route({ method: every, url: base, exposeHeadRoute: false, handler: async (request, reply) => {
    const read = request.method === "HEAD" || isPrefetch(request) || (request.method === "GET" && !asksSomething(request.url)
      && !(asksIfDeclared(request.url) && declaresLinkOrigin(request.url, (await client.options()).options)))
    if (read || path !== "/") return read ? viewer(request, reply) : failure(request, reply, 404, "trigger not found")
    return invoke(request, reply)
  } })
  if (path !== "/") app.route({ method: every, url: base + path.slice(1), exposeHeadRoute: false, handler: invoke })
  app.post(base + "send", async (request, reply) => {
    const prompt = (request.body as { prompt?: unknown } | null)?.prompt
    if (typeof prompt !== "string" || !prompt.trim()) return failure(request, reply, 400, "invalid request body")
    if (!admit()) { reply.header("Retry-After", "10"); return failure(request, reply, 429, "too many requests; retry shortly") }
    const result = await sendPageMessage(prompt, kernel, visitorOf(request), limit)
    return respond(request, reply, result)
  })
  app.post(base + "resend", async (request, reply) => {
    const promptId = (request.body as { prompt_id?: unknown } | null)?.prompt_id
    if (typeof promptId !== "string" || !promptId) return failure(request, reply, 400, "invalid request body")
    if (!admit()) { reply.header("Retry-After", "10"); return failure(request, reply, 429, "too many requests; retry shortly") }
    // The kernel sends a firing again once; a second click or an old page finds it already handled.
    try { await client.resend(promptId, visitorOf(request) ?? "") } catch { return failure(request, reply, 409, "this message is no longer waiting to be sent again") }
    reply.header("Cache-Control", "no-store")
    return reply.code(202).send({ prompt_id: promptId })
  })
  // A picture is named by the answer it stands in, never by a path the browser sends.
  app.get(base + "workspace-image", async (request, reply) => {
    const { prompt_id: promptId, image } = request.query as { prompt_id?: unknown; image?: unknown }
    if (typeof promptId !== "string" || !promptId || typeof image !== "string" || !/^\d{1,4}$/.test(image)) return reply.code(400).send({ error: "invalid picture" })
    const visitor = visitorOf(request)
    const picture = visitor === undefined ? null : await client.picture(promptId, Number(image), visitor).catch(() => null)
    if (!picture) return reply.code(404).header("Cache-Control", "no-store").send({ error: "image unavailable" })
    return reply.header("Cache-Control", "no-store").header("X-Content-Type-Options", "nosniff").type(picture.mime).send(picture.bytes)
  })
  app.get(base + "history", async (request, reply) => {
    const cursor = (request.query as { before?: string }).before
    const before = cursor === undefined ? null : Number(cursor)
    if (before !== null && (!Number.isSafeInteger(before) || before < 0)) return reply.code(400).send({ error: "invalid history cursor" })
    return reply.header("Cache-Control", "no-store").send(await client.conversation(visitorOf(request), before))
  })
  app.get(base + "events", (request, reply) => {
    reply.hijack()
    reply.raw.writeHead(200, { "Content-Type": "text/event-stream", "Cache-Control": "no-cache, no-store", Connection: "keep-alive" })
    reply.raw.write(": connected\n\n")
    const viewer: Viewer = { response: reply.raw, visitor: visitorOf(request), sent: "", working: false, blocked: false, pending: false, reading: false }
    viewers.add(viewer)
    const heartbeat = setInterval(() => { if (!reply.raw.destroyed) reply.raw.write(": keepalive\n\n") }, 15_000)
    request.raw.once("close", () => { clearInterval(heartbeat); viewers.delete(viewer); clearTimeout(viewer.timer) })
    void read(viewer)
  })
  app.setErrorHandler((error, request, reply) => {
    const code = error && typeof error === "object" && "statusCode" in error ? Number(error.statusCode) : 503
    const message = error instanceof Error ? error.message : "agent offline"
    const status = code === 413 ? 413 : [400, 401, 403, 404, 409, 415, 502].includes(code) ? code : /not found|no longer exists|agent_not_found/.test(message) ? 404 : 503
    return failure(request, reply, status, status === 413 ? "payload too large" : status === 404 ? "trigger not found" : status === 502 ? "delivery unconfirmed; check agent history before sending again" : status === 401 || status === 403 ? "agent access denied" : status === 409 ? "agent request refused" : status === 400 || status === 415 ? "invalid request body" : "agent offline")
  })
  app.addHook("onClose", async () => {
    unsubscribe()
    for (const viewer of viewers) { clearTimeout(viewer.timer); viewer.response.end() }
    viewers.clear()
    await client.close()
  })
  return app
}
