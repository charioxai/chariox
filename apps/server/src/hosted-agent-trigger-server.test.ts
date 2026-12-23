import test from "node:test"
import assert from "node:assert/strict"
import Fastify from "fastify"
import {buildHostedAgentTriggerServer} from "./hosted-agent-trigger-server.js"
import {remoteAdmission} from "./agent-trigger-admission.js"
import type {AgentHttpOptions, TriggerReply} from "@chariox/agent-trigger-gateway/http-trigger"

// MP-08 / MP-09 / MP-10 / MP-11: runtime bytes never enter the control-plane request.
async function fixture(options: AgentHttpOptions = {route: "/", methods: ["GET", "POST"], parser: {kind: "json"}, mode: "async"}) {
  const control = Fastify(), metadata: Array<{url: string; body: unknown; cookie: string | undefined}> = [], requests: unknown[] = [], reads: unknown[] = [], replies: TriggerReply[] = []
  let denied = 0, closed = 0
  control.post("/admission-service/deployments/:id/admission", async (request, reply) => {
    metadata.push({url: request.url, body: request.body, cookie: request.headers.cookie})
    if (denied) return reply.code(denied).send({error: "refused"})
    reply.header("content-security-policy", "default-src 'self'; frame-ancestors 'none'")
    reply.header("x-content-type-options", "nosniff")
    reply.header("x-internal-admission", "not-public")
    reply.header("set-cookie", "cloud=session; HttpOnly; Secure; Path=/")
    return {deployment: {id: (request.params as {id: string}).id, kernelId: "kernel", sessionId: "session", triggerId: "trigger"}, ...((request.body as {publicKeyThumbprint?: string}).publicKeyThumbprint ? {bootstrap: {relayUrl: "wss://relay.example", relayToken: "test-grant", relayTokenExpiresAt: new Date(Date.now() + 60_000).toISOString(), target: {daemonId: "kernel", kernelRef: "kernel"}}} : {})}
  })
  await control.listen({host: "127.0.0.1", port: 0})
  const address = control.server.address();assert(address && typeof address === "object")
  const app = buildHostedAgentTriggerServer({publicOrigin: "https://cloud.example", signInPath: "/auth/login", admission: remoteAdmission({url: `http://127.0.0.1:${address.port}/admission-service/deployments/{id}/admission`, publicOrigin: new URL("https://cloud.example"), forwardedHeaders: ["cookie", "x-chariox-browser-session", "accept"]}), connect: (async (kernel: string, bootstrap: (key: string) => Promise<unknown>, origin: string) => {
    assert.equal(kernel, "kernel");assert.equal(origin, "https://cloud.example");await bootstrap("a".repeat(64))
    return {send: async (value: unknown) => {
      if (Object.hasOwn(value as object, "ReadAgentTriggerHttpOptions")) {reads.push(value);return {AgentTriggerHttpOptionsRead: {enabled: true, options}}}
      if (Object.hasOwn(value as object, "ReadAgentTriggerReply")) {reads.push(value);return {AgentTriggerReplyRead: {reply: replies.shift() ?? {status: "pending"}}}}
      requests.push(value);return {AgentTriggerInvoked: {invocation: {status: "accepted", prompt_id: `prompt-${requests.length}`, outcome: "queued", visitor: `visitor-${requests.length}`}}}
    }, close: async () => {closed++}}
  }) as never})
  return {app, metadata, requests, reads, replies, closed: () => closed, deny: (status: number) => {denied = status}, close: async () => {await app.close();await control.close()}}
}

test("hosted runtime ingress preserves JSON, form, text and large bodies without sending them to Cloud", async () => {
  const f = await fixture()
  try {
    for (const [index, type, raw] of [[0, "application/json", JSON.stringify({value: "x".repeat(30_000)})], [1, "application/x-www-form-urlencoded", "prompt=RUNTIME_ONLY_MARKER+%CE%BB&extra=%2B"], [2, "text/plain", "RUNTIME_ONLY_MARKER\r\nλ"]] as const) {
      const response = await f.app.inject({method: "POST", url: `/agent-triggers/deployment-${index}/?extra=RUNTIME_QUERY_MARKER`, headers: {"content-type": type, "x-chariox-browser-session": "owner", cookie: "other=value"}, payload: raw})
      assert.equal(response.statusCode, 202);assert.equal(response.json().prompt_id, `prompt-${index + 1}`)
      const payload = (f.requests.at(-1) as {InvokeAgentTrigger: {http: {body_base64: string; content_type: string}}}).InvokeAgentTrigger
      assert.deepEqual(Buffer.from(payload.http.body_base64, "base64"), Buffer.from(raw));assert.equal(payload.http.content_type, type)
    }
    assert.equal(f.closed(), 3)
    const admission = JSON.stringify(f.metadata)
    assert(!admission.includes("RUNTIME_ONLY_MARKER"));assert(!admission.includes("RUNTIME_QUERY_MARKER"));assert(!admission.includes("x".repeat(100)))
    assert(f.metadata.every(item => Object.keys(item.body as object).every(key => key === "publicKeyThumbprint")))
    assert(f.metadata.some(item => item.cookie?.includes("cloud=session")), "new owner cookies are carried into grant admission")
  } finally {await f.close()}
})

test("opening the hosted page, by GET, HEAD, prefetch or signed out, asks admission only and reads nothing from the kernel", async () => {
  const f = await fixture()
  try {
    for (const headers of [{}, {"sec-purpose": "prefetch"}]) {
      const page = await f.app.inject({url: "/agent-triggers/deployment/?prompt=RUNTIME_ONLY_MARKER", method: headers["sec-purpose"] ? "GET" : "HEAD", headers})
      assert.equal(page.statusCode, 200)
      assert(f.metadata.at(-1)?.url.includes("access=read"))
    }
    const page = await f.app.inject({url: "/agent-triggers/deployment/"})
    assert.match(page.body, /data-cloud-deployment="deployment"/);assert.match(page.body, /\/assets\/agent-trigger-viewer.js/)
    assert.equal(page.headers["cache-control"], "private, no-cache")
    assert.equal(page.headers["content-security-policy"], "default-src 'self'; frame-ancestors 'none'")
    assert.equal(page.headers["x-content-type-options"], "nosniff")
    assert.equal(page.headers["x-internal-admission"], undefined)
    assert.deepEqual(f.requests, [])
    const invoked = await f.app.inject({url: "/agent-triggers/deployment/?prompt=RUNTIME_ONLY_MARKER", headers: {"x-chariox-browser-session": "owner"}})
    assert.equal(invoked.statusCode, 202);assert.equal(f.requests.length, 1)
    assert(!JSON.stringify(f.metadata).includes("RUNTIME_ONLY_MARKER"))
    f.deny(401)
    const login = await f.app.inject({url: "/agent-triggers/deployment/?prompt=PRIVATE", headers: {accept: "text/html"}})
    assert.equal(login.statusCode, 302);assert.equal(login.headers.location, "/auth/login?returnTo=%2Fagent-triggers%2Fdeployment%2F")
  } finally {await f.close()}
})

test("hosted HTML invocation redirects to its firing without replay on refresh", async () => {
  const f = await fixture()
  try {
    const fired = await f.app.inject({url: "/agent-triggers/deployment/?prompt=hello", headers: {accept: "text/html"}})
    assert.equal(fired.statusCode, 303)
    assert.equal(fired.headers.location, "/agent-triggers/deployment/#firing-prompt-1")
    assert.equal(fired.headers["cache-control"], "no-store")
    assert.equal(f.requests.length, 1)
    const conversation = await f.app.inject({url: fired.headers.location!.split("#")[0]!, headers: {accept: "text/html"}})
    assert.equal(conversation.statusCode, 200)
    assert.match(conversation.body, /data-cloud-deployment="deployment"/)
    assert.equal(f.requests.length, 1)
  } finally {await f.close()}
})

test("hosted ingress refuses unauthorized work, oversized bodies and excess requests before dispatch", async () => {
  const f = await fixture()
  try {
    f.deny(403)
    assert.equal((await f.app.inject({method: "POST", url: "/agent-triggers/deployment/", payload: "denied"})).statusCode, 403)
    assert.deepEqual(f.requests, [])
    f.deny(0)
    assert.equal((await f.app.inject({method: "POST", url: "/agent-triggers/deployment/", payload: "x".repeat(65_537)})).statusCode, 413)
    assert.deepEqual(f.requests, [])
    for (let i = 0; i < 3; i++) assert.equal((await f.app.inject({method: "POST", url: "/agent-triggers/deployment/", payload: "ok"})).statusCode, 202)
    assert.equal((await f.app.inject({method: "POST", url: "/agent-triggers/deployment/", payload: "limited"})).statusCode, 429)
    assert.equal(f.requests.length, 3)
  } finally {await f.close()}
})

test("AT-30: the hosted ingress honours the trigger's route, methods, parser and sync response", async () => {
  const f = await fixture({route: "/hooks/build", methods: ["POST"], parser: {kind: "webhook"}, mode: "sync", sync_timeout_ms: 2_000, poll_ms: 50})
  const owner = {"x-chariox-browser-session": "owner", "content-type": "application/json", "x-hub-signature-256": "sha256=abc"}
  try {
    f.replies.push({status: "pending"}, {status: "completed", text: "Deployed."})
    const done = await f.app.inject({method: "POST", url: "/agent-triggers/deployment/hooks/build?run=9", headers: owner, payload: JSON.stringify({ref: "main"})})
    assert.equal(done.statusCode, 200);assert.equal(done.json().reply, "Deployed.")
    assert.deepEqual(f.reads.at(-1), {ReadAgentTriggerReply: {session_id: "session", trigger_id: "trigger", prompt_id: "prompt-1", visitor: "visitor-1"}}, "row 1855: only its own request's reply")
    assert(!done.body.includes("visitor"), "the value stays in the ingress")
    const input = (f.requests.at(-1) as {InvokeAgentTrigger: {input: {headers: Record<string, string>; body: unknown; query: unknown}}}).InvokeAgentTrigger.input
    assert.deepEqual(input.body, {ref: "main"});assert.deepEqual(input.query, {run: "9"});assert.equal(input.headers["x-hub-signature-256"], "sha256=abc")
    const wrong = await f.app.inject({method: "GET", url: "/agent-triggers/deployment/hooks/build?prompt=x", headers: owner})
    assert.equal(wrong.statusCode, 405);assert.equal(wrong.headers.allow, "POST")
    assert.equal((await f.app.inject({method: "POST", url: "/agent-triggers/deployment/", headers: owner, payload: "{}"})).statusCode, 404)
    assert.equal(f.requests.length, 1, "refused requests deliver nothing")
    assert(!JSON.stringify(f.metadata).includes("main"), "runtime bytes never reach Cloud admission")
  } finally {await f.close()}
  const paths = await fixture({route: "/ask", methods: ["GET"], parser: {kind: "path_template", template: "/ask/:prompt"}, mode: "async"})
  try {
    const fired = await paths.app.inject({url: "/agent-triggers/deployment/ask/what%20changed", headers: {"x-chariox-browser-session": "owner", accept: "application/json"}})
    assert.equal(fired.statusCode, 202)
    assert.deepEqual({...(paths.requests[0] as {InvokeAgentTrigger: {input: object}}).InvokeAgentTrigger.input}, {prompt: "what changed"})
    const sent = await paths.app.inject({method: "POST", url: "/agent-triggers/deployment/send", headers: {"x-chariox-browser-session": "owner", "content-type": "application/json"}, payload: JSON.stringify({prompt: "from the page"})})
    assert.equal(sent.statusCode, 202)
    assert.deepEqual((paths.requests[1] as {InvokeAgentTrigger: {input: unknown}}).InvokeAgentTrigger.input, {prompt: "from the page"})
    assert.deepEqual(paths.requests.map(request => (request as {InvokeAgentTrigger: {visitor?: string}}).InvokeAgentTrigger.visitor), [undefined, ""], "a program, then a visitor of a page")
  } finally {await paths.close()}
})

/** An ingress whose kernel, like the real one, decides who a visitor is: it knows only the values it gave out itself, each for one trigger. */
async function visitorFixture() {
  const known = new Map<string, {trigger: string; turns: Array<{prompt_id: string; text: string}>}>(), senders: string[] = [], admissionCookies: Array<string | undefined> = [], page = (turns: Array<{prompt_id: string; text: string}>) => ({
    ingress_id: "in", agent_id: "agent", agent_alias: "Desk", enabled: true, online: true, next_before: null,
    turns: turns.map((turn, index) => ({position: index, prompt_id: turn.prompt_id, input: {prompt: turn.text}, sent_at_ms: 1, state: "done", finished_at_ms: 2, answers: [{text: `Answer to ${turn.text}`, at_ms: 2}], answered_elsewhere: false, not_confirmed: false, images: []})),
  })
  let sends = 0
  const app = buildHostedAgentTriggerServer({publicOrigin: "https://cloud.example", admission: {forwardedHeaders: ["cookie"], admit: async call => {
    admissionCookies.push(call.headers.cookie)
    return {status: 200, headers: {}, cookies: call.thumbprint ? [] : ["cloud=session; HttpOnly; Secure; Path=/"], value: {deployment: {id: call.deploymentId, kernelId: "kernel", sessionId: "session", triggerId: `trigger-${call.deploymentId}`}, ...(call.thumbprint ? {bootstrap: {} as never} : {})}}
  }}, connect: (async (_kernel: string, bootstrap: (key: string) => Promise<unknown>) => {
    await bootstrap("a".repeat(64))
    return {send: async (value: Record<string, {trigger_id: string; visitor?: string; input?: {prompt: string}}>) => {
      const [kind, request] = Object.entries(value)[0]!
      const own = request.visitor === undefined ? undefined : known.get(request.visitor), visitor = own?.trigger === request.trigger_id ? own : undefined
      if (kind === "ReadAgentTriggerHttpOptions") return {AgentTriggerHttpOptionsRead: {enabled: true, options: {route: "/", methods: ["GET", "POST"], parser: {kind: "json"}, mode: "async"}}}
      if (kind === "ReadAgentTriggerTranscript") return {AgentTriggerTranscript: {page: page(visitor?.turns ?? [])}}
      assert.equal(kind, "InvokeAgentTrigger")
      const name = visitor ? request.visitor! : `given-${known.size + 1}.sig`, entry = visitor ?? {trigger: request.trigger_id, turns: []}
      known.set(name, entry); senders.push(name)
      entry.turns.push({prompt_id: `prompt-${++sends}`, text: request.input!.prompt})
      return {AgentTriggerInvoked: {invocation: {status: "accepted", prompt_id: `prompt-${sends}`, outcome: "queued", visitor: name}}}
    }, close: async () => {}}
  }) as never})
  /** Keeps cookies the way a browser does: by name and path, sent back only below that path. */
  const browser = () => {
    const jar = new Map<string, {pair: string; path: string}>()
    return {jar, request: async (method: "GET" | "POST", url: string, prompt?: string) => {
      const path = url.split("?")[0]!
      const cookie = [...jar.values()].filter(item => item.path === "/" || path === item.path || path.startsWith(item.path.replace(/\/$/, "") + "/")).map(item => item.pair).join("; ")
      const response = await app.inject({method, url, headers: {accept: "text/html,application/json", "content-type": "application/json", ...(cookie ? {cookie} : {})}, ...(prompt === undefined ? {} : {payload: JSON.stringify({prompt})})})
      for (const line of [response.headers["set-cookie"] ?? []].flat()) {
        const pair = line.split(";")[0]!, at = /; Path=([^;]+)/.exec(line)![1]!
        jar.set(`${pair.split("=")[0]} ${at}`, {pair, path: at})
      }
      return response
    }}
  }
  return {app, browser, senders, admissionCookies}
}
const visitorLine = (response: {headers: Record<string, unknown>}) => ([response.headers["set-cookie"] ?? []].flat() as string[]).filter(line => line.startsWith("chariox_visitor="))

test("row 2056: two messages from one browser reach the same visitor, who reads the answers back", async () => {
  const f = await visitorFixture(), ada = f.browser()
  try {
    const first = await ada.request("POST", "/agent-triggers/desk/send", "ADA_ONE")
    assert.equal(first.statusCode, 202)
    assert.deepEqual(visitorLine(first), ["chariox_visitor=given-1.sig; Path=/agent-triggers/desk; Max-Age=31536000; HttpOnly; Secure; SameSite=Lax"])
    assert(([first.headers["set-cookie"]].flat() as string[]).some(line => line.startsWith("cloud=session")), "the sign-in's own cookie stays")
    assert.doesNotMatch(first.body, /given-/, "the page never holds the value")
    const second = await ada.request("POST", "/agent-triggers/desk/", "ADA_TWO")
    assert.equal(second.statusCode, 303)
    assert.deepEqual(visitorLine(second), [], "a known visitor keeps the value")
    assert.deepEqual(f.senders, ["given-1.sig", "given-1.sig"])
    const read = await ada.request("GET", "/agent-triggers/desk/history")
    assert.equal(read.statusCode, 200);assert.equal(read.headers["cache-control"], "no-store")
    assert.deepEqual(read.json().entries.map((entry: {text: string}) => entry.text), ["ADA_ONE", "Answer to ADA_ONE", "ADA_TWO", "Answer to ADA_TWO"])
    assert.doesNotMatch(read.body, /given-/)
    assert(f.admissionCookies.some(cookie => cookie?.includes("cloud=session")))
    assert(f.admissionCookies.every(cookie => !cookie?.includes("chariox_visitor")), "admission never learns which visitor it is")
  } finally {await f.app.close()}
})

test("row 2056: two browsers never read each other's texts, and a value says nothing at another address", async () => {
  const f = await visitorFixture(), ada = f.browser(), ben = f.browser()
  try {
    await ada.request("POST", "/agent-triggers/desk/send", "ADA_ASKS");await ben.request("POST", "/agent-triggers/desk/send", "BEN_ASKS")
    assert.deepEqual(f.senders, ["given-1.sig", "given-2.sig"])
    const adaReads = (await ada.request("GET", "/agent-triggers/desk/history")).body, benReads = (await ben.request("GET", "/agent-triggers/desk/history")).body
    assert.match(adaReads, /Answer to ADA_ASKS/);assert.doesNotMatch(adaReads, /BEN_/)
    assert.match(benReads, /Answer to BEN_ASKS/);assert.doesNotMatch(benReads, /ADA_/)
    assert.deepEqual((await f.browser().request("GET", "/agent-triggers/desk/history")).json().entries, [], "a browser without a value reads nothing")
    // The other address starts with the same letters; neither the browser nor the kernel takes the value there.
    await ada.request("POST", "/agent-triggers/desk-two/send", "ADA_ELSEWHERE")
    assert.equal(f.senders.at(-1), "given-3.sig")
    const carried = await f.app.inject({url: "/agent-triggers/desk-two/history", headers: {cookie: "chariox_visitor=given-1.sig"}})
    assert.deepEqual(carried.json().entries, [])
  } finally {await f.app.close()}
})

test("row 2056: a changed or invented value becomes a new visitor, never somebody else", async () => {
  const f = await visitorFixture(), ada = f.browser()
  try {
    await ada.request("POST", "/agent-triggers/desk/send", "ADA_ASKS")
    for (const [index, value] of ["given-1.sih", "invented"].entries()) {
      const cookie = `chariox_visitor=${value}`
      assert.deepEqual((await f.app.inject({url: "/agent-triggers/desk/history", headers: {cookie}})).json().entries, [], value)
      const sent = await f.app.inject({method: "POST", url: "/agent-triggers/desk/send", headers: {cookie, "content-type": "application/json"}, payload: JSON.stringify({prompt: "STRANGER"})})
      assert.match(visitorLine(sent)[0]!, new RegExp(`^chariox_visitor=given-${index + 2}\\.sig;`), value)
    }
    assert.doesNotMatch((await ada.request("GET", "/agent-triggers/desk/history")).body, /STRANGER/)
  } finally {await f.app.close()}
})

test("row 2056: reading takes no message's place, and a bad cursor or method is refused", async () => {
  const f = await visitorFixture(), ada = f.browser()
  try {
    for (let i = 0; i < 5; i++) assert.equal((await ada.request("GET", "/agent-triggers/desk/history")).statusCode, 200)
    for (let i = 0; i < 3; i++) assert.equal((await ada.request("POST", "/agent-triggers/desk/send", "x")).statusCode, 202)
    assert.equal((await ada.request("POST", "/agent-triggers/desk/send", "x")).statusCode, 429)
    assert.equal((await ada.request("GET", "/agent-triggers/desk/history?before=-1")).statusCode, 400)
    assert.equal((await ada.request("POST", "/agent-triggers/desk/history", "x")).statusCode, 405)
    let last = 200
    for (let i = 0; i < 40 && last === 200; i++) last = (await ada.request("GET", "/agent-triggers/desk/history")).statusCode
    assert.equal(last, 429)
    for (const path of ["events", "resend"]) assert.equal((await ada.request("GET", `/agent-triggers/desk/${path}`)).statusCode, 410)
  } finally {await f.app.close()}
})

test("row 2056: a webhook's headers reach the agent without the browser's cookies", async () => {
  const f = await fixture({route: "/", methods: ["POST"], parser: {kind: "webhook"}, mode: "async"})
  try {
    const sent = await f.app.inject({method: "POST", url: "/agent-triggers/deployment/", payload: JSON.stringify({ref: "main"}),
      headers: {accept: "text/html", "content-type": "application/json", "x-event": "push", cookie: "chariox_visitor=given.sig; cloud=session"}})
    assert.equal(sent.statusCode, 303)
    const request = (f.requests[0] as {InvokeAgentTrigger: {visitor: string; input: {headers: Record<string, string>}}}).InvokeAgentTrigger
    assert.equal(request.visitor, "given.sig");assert.equal(request.input.headers["x-event"], "push")
    assert.doesNotMatch(JSON.stringify(request.input), /given\.sig|cloud=session/)
  } finally {await f.close()}
})
