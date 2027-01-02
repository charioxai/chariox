import { parseAndValidateRequest } from "./publication-parser.js"
import { asksPrompt, asksSomething, isPrefetch, PREFETCH_REFUSAL } from "./start-rule.js"

/** MP-08 / MP-09 / MP-10 / MP-11: the Workflows panel's HTTP trigger options, as the kernel keeps them. */
export type AgentHttpOptions = {
  route: string
  methods: Array<"GET" | "POST">
  parser: { kind: "path_template"; template: string } | { kind: "json" | "query_params" | "webhook" }
  mode: "async" | "sync"
  sync_timeout_ms?: number
  poll_ms?: number
  input_schema?: unknown
}
/** `visitor` names whoever sent the request: the kernel answers a read about it only to them. */
export type Invocation = { status: "accepted"; prompt_id: string; outcome: "started" | "queued" | "steered"; visitor: string }
  | { status: "offline" | "disabled" | "busy" | "payload_too_large" | "visitors_refused" }
  | { status: "invalid_input"; message: string }
export type TriggerReply = { status: "pending" } | { status: "completed"; text: string } | { status: "answered_elsewhere"; text: string } | { status: "failed"; message: string }
export type HttpBody = { body_base64: string; content_type: string }

/** What a gateway asks the kernel for one firing; the local gateway and the hosted ingress both answer it. */
export type HttpTriggerKernel = {
  options(): Promise<{ enabled: boolean; options: AgentHttpOptions }>
  /** Without `visitor` a program calls, and the kernel answers it alone; a page sends the value it has, or an empty one. */
  invoke(input: unknown, http: HttpBody | null, visitor?: string): Promise<Invocation>
  reply(promptId: string, visitor: string): Promise<TriggerReply>
}

/** A request below the trigger's base address; `path` starts with `/`. */
export type HttpTriggerRequest = {
  method: string
  path: string
  query: Record<string, unknown>
  search: string
  headers: Record<string, string | string[] | undefined>
  body: unknown
  raw: Buffer
  contentType: string
  /** The visitor a browser is known as, if it is. */
  visitor?: string
  /** The gateway cannot say that the owner's program sent this: whatever it looks like, it is a visitor's request. */
  stranger?: boolean
}
/** `visitor` is for the browser or stranger that sent the request; it never stands in the body. */
export type HttpTriggerResponse = { status: number; headers: Record<string, string>; body: unknown; visitor?: string }

const VISITOR_COOKIE = "chariox_visitor"

/** The value the kernel gave this browser. It stays in the cookie: the page's own script never sees it. */
export function visitorOfCookies(cookies: string | undefined): string | undefined {
  for (const pair of (cookies ?? "").split(";")) {
    const [name, value] = pair.trim().split("=", 2)
    if (name === VISITOR_COOKIE && value && /^[\w.-]{1,256}$/.test(value)) return value
  }
  return undefined
}

/** The cookies of a request without that value, for whoever else reads them. */
export function cookiesWithoutVisitor(cookies: string): string {
  return cookies.split(";").map(pair => pair.trim()).filter(pair => pair && pair.split("=", 1)[0]!.trim() !== VISITOR_COOKIE).join("; ")
}

/**
 * Keeps the value for one address and a year. Lax: a link to the page still opens the visitor's own conversation;
 * another website's request does not carry it. An address on the internet is `secure`: only HTTPS carries it.
 */
export function visitorCookie(visitor: string, path: string, secure = false): string {
  return `${VISITOR_COOKIE}=${visitor}; Path=${path}; Max-Age=31536000; HttpOnly;${secure ? " Secure;" : ""} SameSite=Lax`
}

/** The answer, or what is left of it, belongs to somebody else's conversation. */
export function answeredElsewhere(text: string): string {
  return [text.trimEnd(), "Answered in another conversation."].filter(Boolean).join("\n\n")
}

/** The path under the base that takes requests: the route, or its path prompt template. */
export function invocationPath(options: AgentHttpOptions): string {
  return options.parser.kind === "path_template" ? options.parser.template : options.route
}

export function matchesInvocationPath(path: string, options: AgentHttpOptions): boolean {
  const parts = (value: string) => value.split("/").filter(Boolean)
  const want = parts(invocationPath(options)), got = parts(path)
  return want.length === got.length && want.every((part, index) => part.startsWith(":") ? got[index]!.length > 0 : part === got[index])
}

/** Whether a link's origin at the page's own address is this trigger's input; the JSON parser reads only the prompt there. */
export function declaresLinkOrigin(url: string, options: AgentHttpOptions): boolean {
  const schema = options.input_schema as { properties?: object } | null | undefined
  return options.parser.kind !== "json" && matchesInvocationPath("/", options) && asksSomething(url, schema?.properties)
}

const json = (status: number, body: unknown, headers: Record<string, string> = {}): HttpTriggerResponse =>
  ({ status, headers: { "cache-control": "no-store", ...headers }, body })

const refusals = { offline: [503, "agent offline"], disabled: [403, "trigger disabled"], busy: [429, "agent busy; retry shortly"], payload_too_large: [413, "payload too large"],
  visitors_refused: [403, "this page takes no messages"] } as const

/** A gateway's rate limit. It counts requests an agent gets: one that is offline or takes no visitors gives the request back,
 * so nobody uses up the owner's program's share at a closed page. */
export type RateLimit = { admit(): boolean; refund(): void }
const unlimited: RateLimit = { admit: () => true, refund: () => {} }
export const givesBack = (status: Invocation["status"]): boolean => status === "offline" || status === "visitors_refused"

/** One HTTP firing: method, route and parser as configured, then an async or sync response. */
export async function invokeHttpTrigger(request: HttpTriggerRequest, kernel: HttpTriggerKernel, base: string, limit: RateLimit = unlimited,
  sleep: (ms: number) => Promise<void> = ms => new Promise(resolve => setTimeout(resolve, ms))): Promise<HttpTriggerResponse> {
  const { enabled, options } = await kernel.options()
  if (!matchesInvocationPath(request.path, options)) return json(404, { error: "trigger not found" })
  if (!(options.methods as string[]).includes(request.method)) return json(405, { error: `use ${options.methods.join(" or ")}` }, { allow: options.methods.join(", ") })
  if (!enabled) return json(403, { error: "trigger disabled" })
  if (isPrefetch(request)) return PREFETCH_REFUSAL
  // At the page's own address a GET has no body, so the JSON parser reads only the prompt: without one, this visitor wants the page.
  if (request.method === "GET" && request.path === "/" && options.parser.kind === "json" && !asksPrompt(request.search)) return json(303, {}, { location: base })
  let input: unknown
  // A webhook's headers are part of what the agent reads; a browser's cookies say who it is and are not.
  const { cookie: _cookie, ...headers } = request.headers
  try {
    input = await parseAndValidateRequest({ method: request.method, url: request.path + request.search, headers, body: request.body, query: request.query, raw: request.raw }, { parser: options.parser })
  } catch (error) {
    return json(400, { error: error instanceof Error ? error.message : "invalid request" })
  }
  if (!limit.admit()) return json(429, { error: "too many requests; retry shortly" }, { "retry-after": "10" })
  const http = request.method === "POST" ? { body_base64: request.raw.toString("base64"), content_type: request.contentType } : null
  // A browser that opens the address reads the answer on the page, so its request belongs to the page's visitor.
  const visits = request.stranger === true || acceptsHtml(request.headers.accept)
  const result = await kernel.invoke(input, http, visits ? request.visitor ?? "" : undefined)
  if (givesBack(result.status)) limit.refund()
  const response = await answer(result, options, kernel, request, base, sleep)
  return visits && result.status === "accepted" ? { ...response, visitor: result.visitor } : response
}

/** The body of a request as the parsers read it: JSON, form or plain text; GET has none. */
export function decodeBody(method: string, raw: Buffer, contentType: string): { body: unknown } | HttpTriggerResponse {
  if (method !== "POST") return { body: null }
  const type = contentType.split(";")[0]!.trim().toLowerCase()
  if (type === "application/json") {
    try { return { body: raw.length ? JSON.parse(raw.toString("utf8")) : {} } } catch { return json(400, { error: "invalid request body" }) }
  }
  if (type === "application/x-www-form-urlencoded") return { body: Object.fromEntries(new URLSearchParams(raw.toString("utf8"))) }
  if (type === "text/plain" || !type) return { body: raw.toString("utf8") }
  return json(415, { error: "Use JSON, form or plain text" })
}

/** The trigger page's own message box: its text is the input, whatever the route and parser are. */
export async function sendPageMessage(prompt: string, kernel: HttpTriggerKernel, visitor = "", limit: RateLimit = unlimited): Promise<HttpTriggerResponse> {
  const result = await kernel.invoke({ prompt }, null, visitor)
  if (givesBack(result.status)) limit.refund()
  return result.status === "accepted" ? { ...json(202, { firing_id: result.prompt_id, prompt_id: result.prompt_id, outcome: result.outcome }), visitor: result.visitor } : refusal(result)
}

const DEFAULT_SYNC_TIMEOUT_MS = 300_000
const DEFAULT_POLL_MS = 250

function acceptsHtml(accept: string | string[] | undefined): boolean {
  if (typeof accept === "string") return accept.includes("text/html")
  if (Array.isArray(accept)) return accept.some((value) => value.includes("text/html"))
  return false
}

function safeEncodeUriComponent(value: string): string {
  try {
    return encodeURIComponent(value)
  } catch {
    return encodeURIComponent(value.replace(/[\uD800-\uDFFF]/g, "\uFFFD"))
  }
}

function refusal(result: Exclude<Invocation, { status: "accepted" }>): HttpTriggerResponse {
  if (result.status === "invalid_input") return json(400, { error: result.message })
  const [status, error] = Object.hasOwn(refusals, result.status) ? refusals[result.status] : [500, "trigger failed"]
  return json(status, { error }, result.status === "offline" ? { "retry-after": "5" } : result.status === "busy" ? { "retry-after": "10" } : {})
}

async function answer(result: Invocation, options: AgentHttpOptions, kernel: HttpTriggerKernel, request: HttpTriggerRequest, base: string,
  sleep: (ms: number) => Promise<void>): Promise<HttpTriggerResponse> {
  if (result.status !== "accepted") return refusal(result)
  const firing = { firing_id: result.prompt_id, prompt_id: result.prompt_id, outcome: result.outcome, status_url: base }
  if (options.mode === "async") {
    if (acceptsHtml(request.headers.accept)) return { status: 303, headers: { "cache-control": "no-store", location: `${base}#firing-${safeEncodeUriComponent(result.prompt_id)}` }, body: "" }
    return json(202, firing)
  }
  const timeout = typeof options.sync_timeout_ms === "number" && Number.isFinite(options.sync_timeout_ms) && options.sync_timeout_ms > 0
    ? options.sync_timeout_ms
    : DEFAULT_SYNC_TIMEOUT_MS
  const poll = typeof options.poll_ms === "number" && Number.isFinite(options.poll_ms) && options.poll_ms > 0
    ? options.poll_ms
    : DEFAULT_POLL_MS
  const deadline = Date.now() + timeout
  for (;;) {
    const reply = await kernel.reply(result.prompt_id, result.visitor)
    if (reply.status === "completed") return json(200, { ...firing, status: "completed", reply: reply.text })
    if (reply.status === "answered_elsewhere") return json(200, { ...firing, status: "answered_elsewhere", reply: answeredElsewhere(reply.text) })
    if (reply.status === "failed") return json(502, { ...firing, status: "failed", error: reply.message })
    const left = deadline - Date.now()
    if (left <= 0) return json(202, { ...firing, status: "timeout", error: `no reply within ${timeout} ms; the agent keeps working` })
    await sleep(Math.max(1, Math.min(poll, left)))
  }
}
