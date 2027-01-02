import Fastify, {type FastifyRequest, type FastifyReply} from "fastify"
import {AgentTriggerIngressClient, type AgentTriggerRelayBootstrap} from "@chariox/kernel-client/agent-trigger-ingress-client"
import {agentTriggerPage} from "@chariox/agent-trigger-gateway/page"
import {cookiesWithoutVisitor} from "@chariox/agent-trigger-gateway/http-trigger"
import {asksIfDeclared, asksSomething, isPrefetch, refusePrefetch} from "@chariox/agent-trigger-gateway/start-rule"
import {invokeAgentTrigger, type TriggerIngressConnection} from "./hosted-agent-trigger-invoke.js"
import type {TriggerAdmission, TriggerDeployment} from "./agent-trigger-admission.js"

type Admission = {deployment: TriggerDeployment; caller?: unknown; bootstrap?: AgentTriggerRelayBootstrap}
type Options = {
  publicOrigin: string
  admission: TriggerAdmission
  /** Where a signed-out browser navigation goes. Without it a refused sign-in is a plain 401. */
  signInPath?: string
  connect?: typeof AgentTriggerIngressClient.connect
}
const securityHeaders = ["content-security-policy", "content-security-policy-report-only", "x-content-type-options", "x-frame-options", "referrer-policy", "cross-origin-opener-policy", "strict-transport-security"]
const MAX_LIMIT_BUCKETS = 10_000

function isValidHttpErrorStatus(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 400 && value <= 599
}

/** MP-08 / MP-09 / MP-10 / MP-11: this is runtime ingress, separate from Cloud and the opaque relay. */
export function buildHostedAgentTriggerServer(options: Options) {
  const publicOrigin = new URL(options.publicOrigin)
  if (publicOrigin.protocol !== "https:" || publicOrigin.origin !== options.publicOrigin) throw Error("Set the exact HTTPS public origin for agent trigger ingress")
  if (options.signInPath !== undefined && (!options.signInPath.startsWith("/") || options.signInPath.startsWith("//") || /[?#\\\r\n]/.test(options.signInPath))) {
    throw Error("signInPath must be a clean root-relative path")
  }
  const app = Fastify({logger: false, bodyLimit: 65_536})
  app.removeAllContentTypeParsers()
  app.addContentTypeParser("*", {parseAs: "buffer"}, (_request, body, done) => done(null, body))
  const admitted = new WeakMap<FastifyRequest, {row: TriggerDeployment; program: boolean; headers: Record<string, string>; setCookies: string[]}>()
  // Only the kernel knows the names a trigger declares; these requests ask it, and may start the trigger.
  const asking = new WeakSet<FastifyRequest>()
  const limits = new Map<string, {tokens: number; at: number}>()
  // HEAD and a prefetch never fire, nor does a GET of the page at the base that asks nothing; any other request may.
  const access = (request: FastifyRequest) => {
    const path = (request.params as {"*"?: string})["*"] ?? ""
    return request.method === "HEAD" || isPrefetch(request) || (!path && request.method === "GET" && !asksSomething(request.url) && !asking.has(request)) ? "read" : "operate"
  }
  const metadata = async (request: FastifyRequest, reply: FastifyReply, thumbprint?: string): Promise<Admission | undefined> => {
    const saved = admitted.get(request)
    const headers: Record<string, string> = saved?.headers ?? {}
    if (!saved) for (const name of options.admission.forwardedHeaders) {const value = request.headers[name]; if (typeof value === "string") headers[name] = value}
    // Which visitor a browser is stays between it and the kernel.
    if (!saved && headers.cookie !== undefined) {headers.cookie = cookiesWithoutVisitor(headers.cookie); if (!headers.cookie) delete headers.cookie}
    const id = (request.params as {id: string}).id
    // Only authentication and binding metadata cross this boundary.
    const response = await options.admission.admit({deploymentId: id, access: access(request), method: request.method, headers, ...(thumbprint ? {thumbprint} : {})})
    // Preserve the owner's public security policy when serving the document from this ingress.
    for (const name of securityHeaders) {
      const value = response.headers[name]
      if (value) reply.header(name, value)
    }
    if (response.cookies.length) {
      const nextCookies = [...(saved?.setCookies ?? []), ...response.cookies]
      reply.header("set-cookie", nextCookies)
      const jar = new Map<string, string>()
      for (const pair of (headers.cookie ?? "").split(/;\s*/)) {
        const trimmed = pair.trim()
        const eq = trimmed.indexOf("=")
        if (eq > 0) jar.set(trimmed.slice(0, eq), trimmed)
      }
      for (const cookie of response.cookies) {
        const pair = (cookie.split(";")[0] ?? "").trim()
        const eq = pair.indexOf("=")
        if (eq > 0) jar.set(pair.slice(0, eq), pair)
      }
      headers.cookie = [...jar.values()].join("; ")
      if (saved) saved.setCookies = nextCookies
    }
    if (response.status < 200 || response.status > 299) throw Object.assign(Error("admission refused"), {statusCode: [400, 401, 403, 404, 429, 503].includes(response.status) ? response.status : 503})
    const value = response.value
    if (!value?.deployment || value.deployment.id !== id || ![value.deployment.kernelId, value.deployment.sessionId, value.deployment.triggerId].every(item => typeof item === "string" && item.length > 0 && item.length < 256)) throw Error("admission returned an invalid agent binding")
    if (saved && JSON.stringify(saved.row) !== JSON.stringify(value.deployment)) throw Error("Agent deployment changed; reopen its address")
    // Every check of the request has to say it: one that does not makes the caller a visitor.
    const program = value.caller === "program" && (saved?.program ?? true)
    admitted.set(request, {row: value.deployment, program, headers, setCookies: saved ? saved.setCookies : [...response.cookies]})
    return value as Admission
  }
  app.addHook("onClose", async () => {limits.clear()})
  app.get("/ready", async () => ({status: "ready"}))
  for (const url of ["/agent-triggers/:id", "/agent-triggers/:id/", "/agent-triggers/:id/*"]) app.route({method: ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"], url, logLevel: "silent", exposeHeadRoute: false,
    onRequest: async (request, reply) => {await metadata(request, reply)},
    handler: async (request, reply) => {
      const row = admitted.get(request)!.row, base = `/agent-triggers/${encodeURIComponent(row.id)}/`
      const path = (request.params as {"*"?: string})["*"] ?? ""
      if (["events", "history", "resend"].includes(path)) return reply.code(410).send({error: "Runtime history uses the browser's encrypted kernel connection"})
      if (path && request.method === "HEAD") return reply.code(405).headers({"cache-control": "no-store", allow: "GET, POST"}).send()
      if (path && isPrefetch(request)) return refusePrefetch(reply)
      const showPage = () => reply.code(200).header("Cache-Control", "private, no-cache").type("text/html; charset=utf-8").send(agentTriggerPage({alias: "Chariox", online: false, enabled: true, takesVisitors: true, activity: "idle", entries: [], turns: [], nextBefore: null, unconfirmed: [], pictures: []}, base, undefined, {scriptUrl: "/assets/agent-trigger-viewer.js", deploymentId: row.id}))
      const undecided = !path && request.method === "GET" && !isPrefetch(request) && asksIfDeclared(request.url)
      if (access(request) === "read" && !undecided) return showPage()
      const now = performance.now(), limit = limits.get(row.id) ?? {tokens: 3, at: now}
      limit.tokens = Math.min(3, limit.tokens + Math.max(0, now - limit.at) / 10_000); limit.at = now
      if (!limits.has(row.id) && limits.size >= MAX_LIMIT_BUCKETS) {
        for (const [key, bucket] of limits) {
          if (bucket.tokens + Math.max(0, now - bucket.at) / 10_000 >= 3) limits.delete(key)
          if (limits.size < MAX_LIMIT_BUCKETS) break
        }
        if (limits.size >= MAX_LIMIT_BUCKETS) {
          const oldest = limits.keys().next().value
          if (oldest !== undefined) limits.delete(oldest)
        }
      }
      limits.set(row.id, limit)
      if (limit.tokens < 1) return reply.code(429).header("Retry-After", "10").send({error: "too many requests; retry shortly"})
      limit.tokens--
      if (undecided) asking.add(request)
      return invokeAgentTrigger(request, reply, row, base, path, async (): Promise<TriggerIngressConnection> => {
        const connect = options.connect ?? AgentTriggerIngressClient.connect
        const client = await connect(row.kernelId, async thumbprint => {
          const next = await metadata(request, reply, thumbprint)
          if (!next?.bootstrap) throw Object.assign(Error("agent access denied"), {statusCode: reply.statusCode >= 400 ? reply.statusCode : 403})
          return next.bootstrap
        }, publicOrigin.origin)
        try { await metadata(request, reply); return client }
        catch (error) { await client.close(); throw error }
      }, () => admitted.get(request)?.program === true, undecided ? () => { limit.tokens = Math.min(3, limit.tokens + 1); return showPage() } : undefined)
    },
  })
  app.setErrorHandler((error, request, reply) => {
    const rawStatus = (error as {statusCode?: unknown}).statusCode
    const status = isValidHttpErrorStatus(rawStatus) ? rawStatus : 503
    if (status === 401 && options.signInPath && request.method === "GET" && String(request.headers.accept).includes("text/html")) return reply.redirect(`${options.signInPath}?returnTo=${encodeURIComponent(request.url.split("?")[0]!)}`)
    return reply.code(status).header("Cache-Control", "no-store").header("Retry-After", "5").send({error: status === 401 ? "Sign in to open this agent" : status === 403 ? "agent access denied" : status === 404 ? "trigger not found" : status === 413 ? "payload too large" : "agent offline"})
  })
  return app
}
