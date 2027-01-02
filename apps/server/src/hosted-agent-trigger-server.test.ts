import test from "node:test"
import assert from "node:assert/strict"
import Fastify from "fastify"
import {buildHostedAgentTriggerServer} from "./hosted-agent-trigger-server.js"
import {remoteAdmission} from "./agent-trigger-admission.js"
import type {AgentHttpOptions, TriggerReply} from "@chariox/agent-trigger-gateway/http-trigger"
import {agentTriggerPage} from "@chariox/agent-trigger-gateway/page"

// MP-08 / MP-09 / MP-10 / MP-11: runtime bytes never enter the control-plane request.
async function fixture(options: AgentHttpOptions = {route: "/", methods: ["GET", "POST"], parser: {kind: "json"}, mode: "async"}) {
  const control = Fastify(), metadata: Array<{url: string; body: unknown; cookie: string | undefined}> = [], requests: unknown[] = [], reads: unknown[] = [], replies: TriggerReply[] = []
  let denied = 0, operateDenied = 0, closed = 0, caller: unknown, visitorsRefused = false
  control.post("/admission-service/deployments/:id/admission", async (request, reply) => {
    metadata.push({url: request.url, body: request.body, cookie: request.headers.cookie})
    if (denied) return reply.code(denied).send({error: "refused"})
    if (operateDenied && request.url.includes("access=operate")) return reply.code(operateDenied).send({error: "refused"})
    reply.header("content-security-policy", "default-src 'self'; frame-ancestors 'none'")
    reply.header("x-content-type-options", "nosniff")
    reply.header("x-internal-admission", "not-public")
    reply.header("set-cookie", "cloud=session; HttpOnly; Secure; Path=/")
    return {deployment: {id: (request.params as {id: string}).id, kernelId: "kernel", sessionId: "session", triggerId: "trigger"}, ...(caller === undefined ? {} : {caller: typeof caller === "function" ? caller() : caller}), ...((request.body as {publicKeyThumbprint?: string}).publicKeyThumbprint ? {bootstrap: {relayUrl: "wss://relay.example", relayToken: "test-grant", relayTokenExpiresAt: new Date(Date.now() + 60_000).toISOString(), target: {daemonId: "kernel", kernelRef: "kernel"}}} : {})}
  })
  await control.listen({host: "127.0.0.1", port: 0})
  const address = control.server.address();assert(address && typeof address === "object")
  const app = buildHostedAgentTriggerServer({publicOrigin: "https://cloud.example", signInPath: "/auth/login", admission: remoteAdmission({url: `http://127.0.0.1:${address.port}/admission-service/deployments/{id}/admission`, publicOrigin: new URL("https://cloud.example"), forwardedHeaders: ["cookie", "x-chariox-browser-session", "accept"]}), connect: (async (kernel: string, bootstrap: (key: string) => Promise<unknown>, origin: string) => {
    assert.equal(kernel, "kernel");assert.equal(origin, "https://cloud.example");await bootstrap("a".repeat(64))
    return {send: async (value: unknown) => {
      if (Object.hasOwn(value as object, "ReadAgentTriggerHttpOptions")) {reads.push(value);return {AgentTriggerHttpOptionsRead: {enabled: true, options}}}
      if (Object.hasOwn(value as object, "ReadAgentTriggerReply")) {reads.push(value);return {AgentTriggerReplyRead: {reply: replies.shift() ?? {status: "pending"}}}}
      requests.push(value)
      if (visitorsRefused && (value as {InvokeAgentTrigger: {visitor?: string}}).InvokeAgentTrigger.visitor !== undefined) return {AgentTriggerInvoked: {invocation: {status: "visitors_refused"}}}
      return {AgentTriggerInvoked: {invocation: {status: "accepted", prompt_id: `prompt-${requests.length}`, outcome: "queued", visitor: `visitor-${requests.length}`}}}
    }, close: async () => {closed++}}
  }) as never})
  return {app, metadata, requests, reads, replies, closed: () => closed, deny: (status: number) => {denied = status}, denyOperate: (status: number) => {operateDenied = status}, admitAs: (value: unknown) => {caller = value}, refuseVisitors: () => {visitorsRefused = true}, close: async () => {await app.close();await control.close()}}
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

test("hosted viewer keeps history browser-to-kernel; GET, HEAD, prefetch and signed-out navigation use admission only", async () => {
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

test("an empty question, HEAD and a prefetch never reach the kernel at any hosted address", async () => {
  const f = await fixture({route: "/run", methods: ["GET"], parser: {kind: "query_params"}, mode: "async"}), base = "/agent-triggers/deployment/"
  try {
    for (const query of ["?", "?prompt=", "?prompt=%20", "?prompt=&detail=one", "?utm_source="]) {
      const page = await f.app.inject({url: base + query, headers: {accept: "*/*"}})
      assert.equal(page.statusCode, 200);assert.match(page.body, /data-cloud-deployment="deployment"/)
    }
    // More than the three requests the rate limit lets through: none of them counts.
    for (let n = 0; n < 4; n++) {
      const head = await f.app.inject({method: "HEAD", url: base + "run"})
      assert.deepEqual([head.statusCode, head.headers.allow], [405, "GET, POST"])
      assert.equal((await f.app.inject({url: base + "run", headers: {"sec-purpose": "prefetch;prerender"}})).statusCode, 503)
    }
    assert(f.metadata.every(item => item.url.includes("access=read")))
    assert.deepEqual([f.closed(), f.reads.length, f.requests.length], [0, 0, 0])
    assert.equal((await f.app.inject({url: base + "run", headers: {"x-chariox-browser-session": "owner"}})).statusCode, 202)
    assert.equal(f.requests.length, 1, "a route of its own still starts without a question")
  } finally {await f.close()}
})

test("a link's origin shows the hosted page, unless the trigger declares that name as its input now", async () => {
  const options: AgentHttpOptions = {route: "/", methods: ["GET"], parser: {kind: "query_params"}, mode: "async", input_schema: {type: "object", properties: {topic: {type: "string"}}}}
  const f = await fixture(options), url = "/agent-triggers/deployment/?utm_source=share"
  const showsThePage = async (why: string) => {
    const page = await f.app.inject({url})
    assert.equal(page.statusCode, 200, why);assert.match(page.body, /data-cloud-deployment="deployment"/, why)
  }
  try {
    // More than the three requests the rate limit lets through: a page that is only shown counts for none.
    for (let n = 0; n < 4; n++) await showsThePage("not declared")
    assert.deepEqual([f.requests.length, f.closed()], [0, 4])
    options.input_schema = {type: "object", properties: {utm_source: {type: "string"}}}
    const started = await f.app.inject({url, headers: {accept: "application/json"}})
    assert.equal(started.statusCode, 202)
    assert.deepEqual({...(f.requests[0] as {InvokeAgentTrigger: {input: object}}).InvokeAgentTrigger.input}, {utm_source: "share"})
    assert(!JSON.stringify(f.metadata).includes("utm_source"), "the query never reaches the admission service")
    options.parser = {kind: "json"}
    await showsThePage("the JSON parser reads only the prompt of an address")
    options.parser = {kind: "query_params"};options.route = "/run"
    await showsThePage("the trigger has a route of its own")
    assert.equal(f.requests.length, 1)
  } finally {await f.close()}
})

test("whoever may only read the hosted page still gets it at a link with an origin", async () => {
  const f = await fixture({route: "/", methods: ["GET"], parser: {kind: "query_params"}, mode: "async", input_schema: {type: "object", properties: {utm_source: {type: "string"}}}})
  try {
    f.denyOperate(403)
    const page = await f.app.inject({url: "/agent-triggers/deployment/?utm_source=share"})
    assert.equal(page.statusCode, 200);assert.match(page.body, /data-cloud-deployment="deployment"/)
    assert.equal((await f.app.inject({url: "/agent-triggers/deployment/?topic=one"})).statusCode, 403)
    assert.equal(f.requests.length, 0)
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
    assert.deepEqual(paths.requests.map(request => (request as {InvokeAgentTrigger: {visitor?: string}}).InvokeAgentTrigger.visitor), ["", ""], "both are visitors: the admission service names no program")
  } finally {await paths.close()}
})

/** An ingress whose kernel, like the real one, decides who a visitor is: it knows only the values it gave out itself, each for one trigger. */
async function visitorFixture() {
  const known = new Map<string, {trigger: string; texts: string[]}>(), admissionCookies: Array<string | undefined> = []
  let sends = 0
  const app = buildHostedAgentTriggerServer({publicOrigin: "https://cloud.example", admission: {forwardedHeaders: ["cookie"], admit: async call => {
    admissionCookies.push(call.headers.cookie)
    return {status: 200, headers: {}, cookies: call.thumbprint ? [] : ["cloud=session; HttpOnly; Secure; Path=/"], value: {deployment: {id: call.deploymentId, kernelId: "kernel", sessionId: "session", triggerId: `trigger-${call.deploymentId}`}, ...(call.thumbprint ? {bootstrap: {} as never} : {})}}
  }}, connect: (async (_kernel: string, bootstrap: (key: string) => Promise<unknown>) => {
    await bootstrap("a".repeat(64))
    return {send: async (value: Record<string, {trigger_id: string; visitor?: string; input?: {prompt: string}}>) => {
      const [kind, request] = Object.entries(value)[0]!
      if (kind === "ReadAgentTriggerHttpOptions") return {AgentTriggerHttpOptionsRead: {enabled: true, options: {route: "/", methods: ["GET", "POST"], parser: {kind: "json"}, mode: "async"}}}
      assert.equal(kind, "InvokeAgentTrigger")
      const own = request.visitor === undefined ? undefined : known.get(request.visitor), visitor = own?.trigger === request.trigger_id ? own : undefined
      const name = visitor ? request.visitor! : `given-${known.size + 1}.sig`, entry = visitor ?? {trigger: request.trigger_id, texts: []}
      known.set(name, entry); entry.texts.push(request.input!.prompt)
      return {AgentTriggerInvoked: {invocation: {status: "accepted", prompt_id: `prompt-${++sends}`, outcome: "queued", visitor: name}}}
    }, close: async () => {}}
  }) as never})
  /** Keeps cookies the way a browser does: by name and path, sent back only below that path. */
  const browser = () => {
    const jar = new Map<string, {pair: string; path: string}>()
    return async (method: "GET" | "POST", path: string, prompt?: string) => {
      const cookie = [...jar.values()].filter(item => item.path === "/" || path === item.path || path.startsWith(item.path.replace(/\/$/, "") + "/")).map(item => item.pair).join("; ")
      const response = await app.inject({method, url: path, headers: {accept: "text/html,application/json", "content-type": "application/json", ...(cookie ? {cookie} : {})}, ...(prompt === undefined ? {} : {payload: JSON.stringify({prompt})})})
      for (const line of [response.headers["set-cookie"] ?? []].flat()) {
        const pair = line.split(";")[0]!, at = /; Path=([^;]+)/.exec(line)![1]!
        jar.set(`${pair.split("=")[0]} ${at}`, {pair, path: at})
      }
      return response
    }
  }
  /** What the kernel holds for each visitor it knows. */
  const texts = () => Object.fromEntries([...known].map(([name, entry]) => [name, entry.texts]))
  return {app, browser, texts, admissionCookies}
}
const visitorLine = (response: {headers: Record<string, unknown>}) => ([response.headers["set-cookie"] ?? []].flat() as string[]).filter(line => line.startsWith("chariox_visitor="))

test("row 2056: two messages from one browser reach the same visitor", async () => {
  const f = await visitorFixture(), ada = f.browser()
  try {
    const first = await ada("POST", "/agent-triggers/desk/send", "ADA_ONE")
    assert.equal(first.statusCode, 202)
    assert.deepEqual(visitorLine(first), ["chariox_visitor=given-1.sig; Path=/agent-triggers/desk; Max-Age=31536000; HttpOnly; Secure; SameSite=Lax"])
    assert(([first.headers["set-cookie"]].flat() as string[]).some(line => line.startsWith("cloud=session")), "the sign-in's own cookie stays")
    assert.doesNotMatch(first.body, /given-/, "the page never holds the value")
    const second = await ada("POST", "/agent-triggers/desk/", "ADA_TWO")
    assert.equal(second.statusCode, 303)
    assert.deepEqual(visitorLine(second), [], "a known visitor keeps the value")
    assert.deepEqual(f.texts(), {"given-1.sig": ["ADA_ONE", "ADA_TWO"]})
    assert(f.admissionCookies.some(cookie => cookie?.includes("cloud=session")))
    assert(f.admissionCookies.every(cookie => !cookie?.includes("chariox_visitor")), "admission never learns which visitor it is")
    for (const path of ["history", "events", "resend"]) assert.equal((await ada("GET", `/agent-triggers/desk/${path}`)).statusCode, 410, `${path} stays refused, also for a known visitor`)
  } finally {await f.app.close()}
})

test("row 2056: two browsers are two visitors, and a value says nothing at another address", async () => {
  const f = await visitorFixture(), ada = f.browser(), ben = f.browser()
  try {
    await ada("POST", "/agent-triggers/desk/send", "ADA_ASKS");await ben("POST", "/agent-triggers/desk/send", "BEN_ASKS");await ada("POST", "/agent-triggers/desk/send", "ADA_AGAIN")
    // The other address starts with the same letters; neither the browser nor the kernel takes the value there.
    await ada("POST", "/agent-triggers/desk-two/send", "ADA_ELSEWHERE")
    await f.app.inject({method: "POST", url: "/agent-triggers/desk-two/send", headers: {cookie: "chariox_visitor=given-1.sig", "content-type": "application/json"}, payload: JSON.stringify({prompt: "CARRIED_OVER"})})
    assert.deepEqual(f.texts(), {"given-1.sig": ["ADA_ASKS", "ADA_AGAIN"], "given-2.sig": ["BEN_ASKS"], "given-3.sig": ["ADA_ELSEWHERE"], "given-4.sig": ["CARRIED_OVER"]})
  } finally {await f.app.close()}
})

test("row 2056: a changed or invented value becomes a new visitor, never somebody else", async () => {
  const f = await visitorFixture()
  try {
    await f.browser()("POST", "/agent-triggers/desk/send", "ADA_ASKS")
    for (const [index, value] of ["given-1.sih", "invented"].entries()) {
      const sent = await f.app.inject({method: "POST", url: "/agent-triggers/desk/send", headers: {cookie: `chariox_visitor=${value}`, "content-type": "application/json"}, payload: JSON.stringify({prompt: "STRANGER"})})
      assert.match(visitorLine(sent)[0]!, new RegExp(`^chariox_visitor=given-${index + 2}\\.sig;`), value)
    }
    assert.deepEqual(f.texts()["given-1.sig"], ["ADA_ASKS"])
  } finally {await f.app.close()}
})

test("row 2056: the hosted page says in one sentence why earlier answers are not shown, the local page does not", async () => {
  const f = await fixture()
  try {
    const page = (await f.app.inject({url: "/agent-triggers/deployment/"})).body
    assert.equal(page.split('<p id="earlier-note">Earlier answers are not shown at this address, because they only travel encrypted between your browser and the machine.</p>').length, 2)
    const local = agentTriggerPage({alias: "Desk", online: true, enabled: true, takesVisitors: true, activity: "idle", entries: [], turns: [], nextBefore: null, unconfirmed: [], pictures: []}, "/desk/")
    assert.match(local, /id="conversation"/);assert.doesNotMatch(local, /earlier-note"|Earlier answers/)
  } finally {await f.close()}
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

// Row 1999: an admission service may let everybody in, so what it admits is a stranger until it says otherwise.
const visitorsOf = (requests: unknown[]) => requests.map(request => (request as {InvokeAgentTrigger: {visitor?: string}}).InvokeAgentTrigger.visitor)
const post = (url = "/agent-triggers/deployment/", headers: Record<string, string> = {}) => ({method: "POST" as const, url, headers: {"content-type": "text/plain", ...headers}, payload: "hello"})

test("whoever an admission service lets in is a visitor, also without a browser and by every way in", async () => {
  const f = await fixture()
  try {
    assert.equal((await f.app.inject(post())).statusCode, 202)
    assert.equal((await f.app.inject({url: "/agent-triggers/deployment/?prompt=hello", headers: {accept: "application/json"}})).statusCode, 202)
    assert.equal((await f.app.inject(post("/agent-triggers/deployment/", {authorization: "Bearer made-up", "x-chariox-browser-session": "owner"}))).statusCode, 202)
    assert.deepEqual(visitorsOf(f.requests), ["", "", ""], "none of them reaches the owner's own agent")
  } finally {await f.close()}
  const sync = await fixture({route: "/", methods: ["POST"], parser: {kind: "json"}, mode: "sync", sync_timeout_ms: 2_000, poll_ms: 50})
  try {
    sync.replies.push({status: "completed", text: "Hello."})
    const answered = await sync.app.inject(post())
    assert.equal(answered.json().reply, "Hello.");assert(!answered.body.includes("visitor-1"), "the value stays in the ingress")
    assert.deepEqual(visitorsOf(sync.requests), [""])
  } finally {await sync.close()}
})

test("only the exact word of the admission service makes a caller the owner's program, and only when every check says it", async () => {
  for (const [caller, visitor] of [["program", undefined], ["visitor", ""], ["Program", ""], ["", ""], [true, ""], [null, ""], [["program"], ""]] as const) {
    const f = await fixture()
    try {
      f.admitAs(caller)
      assert.equal((await f.app.inject(post())).statusCode, 202)
      assert.deepEqual(visitorsOf(f.requests), [visitor], JSON.stringify(caller))
    } finally {await f.close()}
  }
  for (const turn of [1, 2, 3]) {
    const f = await fixture(); let checks = 0
    try {
      f.admitAs(() => ++checks === turn ? "visitor" : "program")
      assert.equal((await f.app.inject(post())).statusCode, 202)
      assert.equal(checks, 3);assert.deepEqual(visitorsOf(f.requests), [""], `check ${turn} did not say it`)
    } finally {await f.close()}
  }
})

test("where visitors' agents cannot be kept apart, a stranger is refused and the owner's program is served", async () => {
  const f = await fixture()
  try {
    f.refuseVisitors()
    const refused = await f.app.inject(post())
    assert.deepEqual([refused.statusCode, refused.json()], [403, {error: "this page takes no messages"}])
    f.admitAs("program")
    assert.equal((await f.app.inject(post())).statusCode, 202)
    assert.deepEqual(visitorsOf(f.requests), ["", undefined])
  } finally {await f.close()}
})
