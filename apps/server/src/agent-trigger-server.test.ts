// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
import test from "node:test"
import assert from "node:assert/strict"
import { buildAgentTriggerServer, loopbackHost } from "./agent-trigger-server.js"
import { visitorConversation, type Invocation } from "./agent-trigger-client.js"
import type { VisitorTurn } from "@chariox/agent-trigger-gateway/types"
import type { InjectOptions } from "fastify"
import type { AgentHttpOptions, TriggerReply } from "@chariox/agent-trigger-gateway/http-trigger"

/** Stands in for the kernel: it knows every visitor by the value it gave them and answers each read with their requests only. */
async function fixture(httpOptions: AgentHttpOptions = { route: "/", methods: ["GET", "POST"], parser: { kind: "json" }, mode: "async" }) {
  const trigger = { enabled: true }
  let online = true, takesVisitors = true
  const invocations: unknown[] = []
  const bodies: Array<{ body_base64: string; content_type: string } | null> = []
  const replies: TriggerReply[] = []
  let refusal: Invocation | null = null
  const resends: string[] = []
  const visitors = new Map<string, VisitorTurn[]>()
  const callers: Array<string | undefined> = []
  let changed: (output: boolean) => void = () => {}
  let reads = 0
  const open = (visitor: string | undefined) => {
    if (visitor !== undefined && visitors.has(visitor)) return visitor
    const value = `value-${visitors.size + 1}.sig`
    visitors.set(value, [])
    return value
  }
  const own = (visitor: string, promptId: string) => visitors.get(visitor)?.find(turn => turn.prompt_id === promptId)
  const client = {
    triggerId: "http-test",
    async ingress() { return "local-test" },
    async open(visitor: string | undefined) { return open(visitor) },
    async subscribe() {}, async close() {}, onChange(callback: (output: boolean) => void) { changed = callback; return () => {} },
    async resend(promptId: string, visitor: string) { if (!own(visitor, promptId)) throw Error("this visitor sent no such request"); resends.push(promptId) },
    async options() { return { enabled: trigger.enabled, options: httpOptions } },
    async reply(promptId: string, visitor: string): Promise<TriggerReply> { assert.ok(own(visitor, promptId), "a reply is read by whoever sent the request"); return replies.shift() ?? { status: "pending" } },
    async invoke(input: unknown, http: { body_base64: string; content_type: string } | null, visitor?: string): Promise<Invocation> {
      if (!online) return { status: "offline" }
      if (!takesVisitors && visitor !== undefined) return { status: "visitors_refused" }
      if (refusal) return refusal
      invocations.push(input); bodies.push(http); callers.push(visitor)
      const value = open(visitor), n = invocations.length
      visitors.get(value)!.push({ position: n, prompt_id: `prompt-${n}`, input, sent_at_ms: n, state: "working", finished_at_ms: null, answers: [], answered_elsewhere: false, not_confirmed: false, images: [], new_conversation: false })
      return { status: "accepted", prompt_id: `prompt-${n}`, outcome: "started", visitor: value }
    },
    async picture(promptId: string, image: number, visitor: string) { return own(visitor, promptId)?.images[image] === "charts/cost.png" ? { mime: "image/png", bytes: Buffer.from("png-bytes") } : null },
    async conversation(visitor: string | undefined, before: number | null = null) {
      reads++
      const turns = (visitor === undefined ? undefined : visitors.get(visitor)) ?? []
      return visitorConversation({ ingress_id: "local-test", agent_id: "agent-test", agent_alias: "Test agent", online, enabled: trigger.enabled, takes_visitors: takesVisitors, turns: turns.filter(turn => before === null || turn.position < before), next_before: null })
    },
  }
  const app = await buildAgentTriggerServer(client, "127.0.0.1")
  /** A browser: it keeps the cookie the page gives it. */
  const browser = () => {
    let cookie = ""
    const request = async (options: InjectOptions) => {
      const response = await app.inject({ ...options, headers: { accept: "text/html", ...options.headers, ...(cookie ? { cookie } : {}) } })
      const set = response.headers["set-cookie"]
      if (set) cookie = String(set).split(";")[0]!
      return response
    }
    return { request, get cookie() { return cookie }, get visitor() { return cookie.split("=")[1]! } }
  }
  const turnOf = (promptId: string) => [...visitors.values()].flat().find(turn => turn.prompt_id === promptId)!
  return { app, trigger, invocations, bodies, replies, resends, callers, browser, turnOf, change: (output: boolean) => changed(output), get reads() { return reads },
    refuse: (value: Invocation) => { refusal = value }, offline: () => { online = false }, refuseVisitors: () => { takesVisitors = false } }
}
const initial = (body: string) => JSON.parse(body.match(/id="initial-conversation">([^]*?)<\/script>/)![1]!) as ReturnType<typeof visitorConversation>

test("row 1860: where an agent answers no visitor the page says so and takes nothing, and a program is still served", async () => {
  const f = await fixture()
  try {
    const ada = f.browser()
    await ada.request({ url: "/local-test/" })
    await ada.request({ method: "POST", url: "/local-test/send", payload: { prompt: "BEFORE" }, headers: { accept: "application/json" } })
    f.refuseVisitors()
    const page = await ada.request({ url: "/local-test/" })
    assert.equal(page.statusCode, 200)
    assert.match(page.body, /<p id="offline-hint">This page takes no messages\. Its owner sees why in the agent&#39;s HTTP trigger menu\.<\/p>/)
    assert.match(page.body, /<textarea[^>]* disabled>/)
    assert.match(page.body, /<button id="send" disabled>/)
    assert.match(page.body, /BEFORE/, "what the visitor sent before stays readable")
    const sent = await ada.request({ method: "POST", url: "/local-test/send", payload: { prompt: "AFTER" }, headers: { accept: "application/json" } })
    assert.deepEqual([sent.statusCode, sent.json()], [403, { error: "this page takes no messages" }])
    for (let i = 0; i < 4; i++) assert.equal((await ada.request({ url: "/local-test/?prompt=AFTER" })).statusCode, 403, "a refused request does not use up the program's share")
    const program = await f.app.inject({ method: "POST", url: "/local-test/", payload: { build: 1 }, headers: { accept: "application/json" } })
    assert.equal(program.statusCode, 202)
    assert.equal(f.invocations.length, 2)
  } finally { await f.app.close() }
})

test("row 1855: two visitors each get their own requests and answers, on the first load, after a reload and with a late answer", async () => {
  const f = await fixture()
  try {
    const ada = f.browser(), ben = f.browser()
    const first = await ada.request({ url: "/local-test/" })
    assert.match(String(first.headers["set-cookie"]), /^chariox_visitor=value-1\.sig; Path=\/local-test\/; Max-Age=\d+; HttpOnly; SameSite=Lax$/)
    assert.deepEqual(initial(first.body).entries, [])
    await ben.request({ url: "/local-test/" })
    assert.notEqual(ada.visitor, ben.visitor)
    const sent = await ada.request({ method: "POST", url: "/local-test/send", payload: { prompt: "ADA_ASKS" }, headers: { accept: "application/json" } })
    assert.equal(sent.statusCode, 202)
    assert.equal(sent.headers["set-cookie"], undefined, "a known visitor keeps the value")
    await ben.request({ method: "POST", url: "/local-test/send", payload: { prompt: "BEN_ASKS" }, headers: { accept: "application/json" } })
    assert.deepEqual(f.callers, [ada.visitor, ben.visitor])
    f.turnOf("prompt-1").answers = [{ text: "ADA_LATE_ANSWER", at_ms: 9 }]
    f.turnOf("prompt-2").answers = [{ text: "BEN_ANSWER", at_ms: 5 }]
    for (const url of ["/local-test/", "/local-test/history", "/local-test/history?before=99"]) {
      const adaReads = await ada.request({ url }), benReads = await ben.request({ url })
      assert.match(adaReads.body, /ADA_ASKS[^]*ADA_LATE_ANSWER/, url)
      assert.doesNotMatch(adaReads.body, /BEN_/, url)
      assert.match(benReads.body, /BEN_ASKS[^]*BEN_ANSWER/, url)
      assert.doesNotMatch(benReads.body, /ADA_/, url)
      assert.equal(adaReads.headers["cache-control"], "no-store", url)
      for (const page of [adaReads, benReads]) assert.doesNotMatch(page.body, /value-\d/, "the page never holds the value")
    }
    const stranger = f.browser()
    assert.deepEqual(initial((await stranger.request({ url: "/local-test/" })).body).entries, [])
    const unknown = await f.app.inject({ url: "/local-test/", headers: { cookie: "chariox_visitor=made-up.value" } })
    assert.deepEqual(initial(unknown.body).entries, [])
    assert.match(String(unknown.headers["set-cookie"]), /^chariox_visitor=value-/, "an unknown value is a new visitor")
    assert.doesNotMatch((await f.app.inject("/local-test/history")).body, /ADA_|BEN_/)
  } finally { await f.app.close() }
})

test("row 1855: live updates carry the visitor's own page only, and only when it changed", async () => {
  const f = await fixture()
  const origin = await f.app.listen({ host: "127.0.0.1", port: 0 })
  const stop = new AbortController()
  const until = async (done: () => boolean) => { for (const end = Date.now() + 5_000; !done();) { assert.ok(Date.now() < end, "timed out"); await new Promise(resolve => setTimeout(resolve, 10)) } }
  try {
    const people = [f.browser(), f.browser()]
    const streams = [] as Array<{ text: string }>
    for (const [index, person] of people.entries()) {
      await person.request({ url: "/local-test/" })
      await person.request({ method: "POST", url: "/local-test/send", payload: { prompt: `ASKS_${index}` } })
      const response = await fetch(`${origin}/local-test/events`, { headers: { cookie: person.cookie }, signal: stop.signal })
      const stream = { text: "" }
      streams.push(stream)
      void (async () => { for await (const chunk of response.body!) stream.text += Buffer.from(chunk as Uint8Array).toString() })().catch(() => {})
    }
    await until(() => streams.every((stream, index) => stream.text.includes(`ASKS_${index}`)))
    f.turnOf("prompt-1").answers = [{ text: "ANSWER_0", at_ms: 5 }]
    f.change(true)
    await until(() => streams[0]!.text.includes("ANSWER_0"))
    f.change(false)
    await new Promise(resolve => setTimeout(resolve, 400))
    assert.doesNotMatch(streams[0]!.text, /ASKS_1/)
    assert.doesNotMatch(streams[1]!.text, /ASKS_0|ANSWER_0/)
    assert.equal(streams[1]!.text.match(/event:/g)!.length, 1, "a page that did not change hears nothing")
    for (const stream of streams) assert.doesNotMatch(stream.text, /event: output/)
    // An answer in many pieces is read a few times, not once for each piece, and not for a visitor who waits for nothing.
    f.turnOf("prompt-2").state = "done"
    f.change(false)
    await new Promise(resolve => setTimeout(resolve, 400))
    const before = f.reads
    for (let piece = 0; piece < 200; piece++) f.change(true)
    await new Promise(resolve => setTimeout(resolve, 400))
    assert.equal(f.reads - before, 1)
  } finally { stop.abort(); await f.app.close() }
})

test("row 1855: an address opened in the browser belongs to that browser; a program gets its own answer and no cookie", async () => {
  const f = await fixture()
  try {
    const ada = f.browser()
    const fired = await ada.request({ url: "/local-test/?prompt=FROM_THE_ADDRESS" })
    assert.equal(fired.statusCode, 303)
    assert.match(String(fired.headers["set-cookie"]), /HttpOnly/)
    assert.match((await ada.request({ url: "/local-test/" })).body, /FROM_THE_ADDRESS/)
    const program = await f.app.inject({ method: "POST", url: "/local-test/", payload: { prompt: "program" }, headers: { cookie: ada.cookie } })
    assert.equal(program.headers["set-cookie"], undefined)
    assert.doesNotMatch(program.body, /value-/)
    assert.deepEqual(f.callers, ["", undefined])
    assert.doesNotMatch((await ada.request({ url: "/local-test/" })).body, /program/)
  } finally { await f.app.close() }
})

test("MP-08/MP-10/MP-11: non-loopback ingress is refused", () => {
  for (const host of ["0.0.0.0", "::", "example.org"]) assert.throws(() => loopbackHost(host), /loopback/)
  assert.equal(loopbackHost("127.0.0.1"), "127.0.0.1")
})
test("row 2000: a program without the key in the address reaches nothing and is not told the key", async () => {
  const f = await fixture()
  try {
    const refused = [
      ...(["GET", "HEAD", "POST", "PUT", "DELETE", "OPTIONS"] as const).map(method => ({ method, url: "/" })),
      ...["/http-test/", "/http-test/?prompt=hi", "/local-tes/", "/local-test2/", "/local-tesT/?prompt=hi", "//local-test/", "/x/local-test/?prompt=hi", "/local-test%2f?prompt=hi", "/health", "/local-tes/events", "/favicon.ico"].map(url => ({ method: "GET" as const, url })),
      { method: "POST" as const, url: "/http-test/", payload: { prompt: "hi" } },
      { method: "POST" as const, url: "/http-test/send", payload: { prompt: "hi" } },
      { method: "GET" as const, url: "/", headers: { host: "other.example" } },
    ]
    for (const accept of ["application/json", "text/html"]) for (const request of refused) {
      const response = await f.app.inject({ ...request, headers: { ...("headers" in request ? request.headers : {}), accept } })
      assert.equal(response.statusCode, 401, `${request.method} ${request.url}`)
      assert.doesNotMatch(response.body + JSON.stringify(response.headers), /local-test/, "a refusal does not tell the key")
      if (request.method !== "HEAD") assert.match(response.body, /This address needs its key/)
      assert.equal(response.headers["set-cookie"], undefined, "a refused program is no visitor")
    }
    assert.equal(f.reads, 0, "a refusal asks the kernel nothing")
    assert.equal(f.invocations.length, 0)
    // The kernel asks whether its gateway is up by the trigger's id and learns nothing else.
    const ready = await f.app.inject("/http-test/health")
    assert.deepEqual([ready.statusCode, ready.json()], [200, { trigger_id: "http-test" }])
    assert.equal((await f.app.inject("/local-test/")).statusCode, 200)
    assert.equal((await f.app.inject("/local-test/none")).statusCode, 404)
  } finally { await f.app.close() }
})
test("a link's origin shows the page, unless the trigger declares that name as its input now", async () => {
  const options: AgentHttpOptions = { route: "/", methods: ["GET"], parser: { kind: "query_params" }, mode: "async", input_schema: { type: "object", properties: { topic: { type: "string" } } } }
  const f = await fixture(options)
  const showsThePage = async (why: string) => {
    const page = await f.app.inject("/local-test/?utm_source=share")
    assert.equal(page.statusCode, 200, why)
    assert.match(page.body, /id="initial-conversation"/, why)
  }
  try {
    await showsThePage("not declared")
    options.input_schema = { type: "object", properties: { utm_source: { type: "string" } } }
    const started = await f.app.inject("/local-test/?utm_source=share")
    assert.equal(started.statusCode, 202)
    assert.deepEqual(f.invocations.map(input => ({ ...input as object })), [{ utm_source: "share" }])
    options.parser = { kind: "json" }
    await showsThePage("the JSON parser reads only the prompt of an address")
    assert.equal(f.invocations.length, 1)
  } finally { await f.app.close() }
})

test("MP-08/MP-10/MP-11: URL GET and POST invoke once; HEAD and prefetch do not", async () => {
  const f = await fixture()
  try {
    for (const request of [{ method: "HEAD" as const, url: "/local-test/?prompt=unfurl" },
      { method: "GET" as const, url: "/local-test/?prompt=prefetch", headers: { "sec-purpose": "prefetch" } }]) {
      assert.equal((await f.app.inject(request)).statusCode, 200)
    }
    for (const url of ["/local-test/?", "/local-test/?prompt=", "/local-test/?prompt=%20", "/local-test/?prompt=&detail=one", "/local-test/?utm_source=share"]) {
      const page = await f.app.inject({ url, headers: { accept: "*/*" } })
      assert.equal(page.statusCode, 200)
      assert.match(page.body, /id="initial-conversation"/, `${url} shows the page`)
    }
    const unread = await f.app.inject("/local-test/?ref=newsletter")
    assert.deepEqual([unread.statusCode, unread.headers.location], [303, "/local-test/"], "the JSON parser reads only the prompt of an address")
    assert.equal(f.invocations.length, 0)
    assert.equal((await f.app.inject({ method: "GET", url: "/local-test/?prompt=hello&detail=one", headers: { accept: "application/json" } })).statusCode, 202)
    assert.equal((f.invocations[0] as { prompt: string }).prompt, "hello")
    const response = await f.app.inject({ method: "POST", url: "/local-test/", payload: { prompt: "second" }, headers: { accept: "text/html" } })
    assert.equal(response.statusCode, 303)
    assert.match(response.headers.location!, /^\/local-test\/#firing-/)
    assert.equal(f.invocations.length, 2)
  } finally { await f.app.close() }
})
test("MP-08/MP-10/MP-11: a request cannot escape the page's JSON script", async () => {
  const f = await fixture()
  try {
    const ada = f.browser(), text = "</script><script>bad()</script>"
    await ada.request({ url: "/local-test/" })
    await ada.request({ method: "POST", url: "/local-test/send", payload: { prompt: text } })
    const response = await ada.request({ url: "/local-test/" })
    assert.doesNotMatch(response.body, /<script>bad\(\)<\/script>/)
    assert.equal(initial(response.body).entries[0]?.text, text)
    assert.equal(f.invocations.length, 1)
  } finally { await f.app.close() }
})
test("the trigger page follows the light or dark setting of the visitor's device", async () => {
  const f = await fixture()
  try {
    const { body } = await f.app.inject("/local-test/")
    assert.doesNotMatch(body, /<html[^>]*data-theme/)
    assert.match(body, /:root\{color-scheme:light dark;/)
    assert.match(body, /@media\(prefers-color-scheme:light\)\{:root\{--text:/)
  } finally { await f.app.close() }
})
test("AT-10: a malformed JSON body is a 400 while the agent is online, and never enqueues", async () => {
  const f = await fixture()
  try {
    const response = await f.app.inject({ method: "POST", url: "/local-test/", headers: { "content-type": "application/json" }, payload: "{nope" })
    assert.equal(response.statusCode, 400)
    assert.deepEqual(response.json(), { error: "invalid request body" })
    assert.equal(f.invocations.length, 0)
  } finally { await f.app.close() }
})
test("MP-08/MP-10/MP-11: offline, disabled, payload and rate limits never enqueue", async () => {
  const f = await fixture()
  try {
    f.offline()
    assert.equal((await f.app.inject({ method: "POST", url: "/local-test/", payload: { prompt: "later" } })).statusCode, 503)
    assert.equal(f.invocations.length, 0)
    f.trigger.enabled = false
    assert.equal((await f.app.inject({ method: "POST", url: "/local-test/", payload: {} })).statusCode, 403)
    assert.equal(f.invocations.length, 0)
    assert.equal((await f.app.inject({ method: "POST", url: "/local-test/", payload: { prompt: "a".repeat(70_000) } })).statusCode, 413)
  } finally { await f.app.close() }
  const active = await fixture()
  try {
    for (let n = 0; n < 3; n++) assert.equal((await active.app.inject({ method: "POST", url: "/local-test/", payload: {} })).statusCode, 202)
    const limited = await active.app.inject({ method: "POST", url: "/local-test/", payload: {} })
    assert.equal(limited.statusCode, 429)
    assert.equal(limited.headers["retry-after"], "10")
    assert.equal(active.invocations.length, 3)
  } finally { await active.app.close() }
})
test("MP-08/MP-10/MP-11: other websites cannot read or invoke the local page, the page itself still works", async () => {
  const f = await fixture()
  const local = { host: "127.0.0.1:41000" }
  const statuses = async (requests: { method: "GET" | "POST"; url: string; payload?: { prompt: string }; headers: Record<string, string> }[]) =>
    Promise.all(requests.map(async request => (await f.app.inject(request)).statusCode))
  try {
    assert.deepEqual(await statuses([
      { method: "POST", url: "/local-test/", payload: { prompt: "rebound" }, headers: { host: "attacker.example:41000" } },
      { method: "GET", url: "/local-test/history", headers: { host: "attacker.example" } },
      { method: "POST", url: "/local-test/", payload: { prompt: "form" }, headers: { ...local, origin: "https://attacker.example" } },
      { method: "POST", url: "/local-test/", payload: { prompt: "sandboxed" }, headers: { ...local, origin: "null" } },
      { method: "GET", url: "/local-test/history", headers: { ...local, origin: "https://attacker.example", "sec-fetch-site": "cross-site", "sec-fetch-mode": "cors" } },
      { method: "GET", url: "/local-test/?prompt=link", headers: { ...local, "sec-fetch-site": "cross-site", "sec-fetch-mode": "navigate" } },
      { method: "POST", url: "/local-test/", payload: { prompt: "image" }, headers: { ...local, "sec-fetch-site": "same-site" } },
    ]), [403, 403, 403, 403, 403, 403, 403])
    assert.equal(f.invocations.length, 0)
    const refused = await f.app.inject({ method: "GET", url: "/local-test/", headers: { host: "attacker.example", accept: "text/html" } })
    assert.match(refused.body, /Another website sent this request/)
    assert.doesNotMatch(refused.body, /id="initial-conversation"/)
    assert.deepEqual(await statuses([
      { method: "GET", url: "/local-test/", headers: { ...local, "sec-fetch-site": "cross-site", "sec-fetch-mode": "navigate", accept: "text/html" } },
      { method: "GET", url: "/local-test/history", headers: { ...local, origin: "http://127.0.0.1:41000", "sec-fetch-site": "same-origin", "sec-fetch-mode": "cors" } },
      { method: "POST", url: "/local-test/", payload: { prompt: "page" }, headers: { ...local, origin: "http://127.0.0.1:41000", "sec-fetch-site": "same-origin" } },
      { method: "GET", url: "/local-test/?prompt=typed", headers: { ...local, "sec-fetch-site": "none", "sec-fetch-mode": "navigate", accept: "application/json" } },
      { method: "POST", url: "/local-test/", payload: { prompt: "curl" }, headers: { host: "[::1]:41000" } },
    ]), [200, 200, 202, 202, 202])
    assert.equal(f.invocations.length, 3)
  } finally { await f.app.close() }
})

test("MP-08/MP-10: the page lists the visitor's unconfirmed request and resends it once, refusing other websites and other visitors", async () => {
  const f = await fixture()
  try {
    const ada = f.browser(), ben = f.browser()
    await ada.request({ url: "/local-test/" }); await ben.request({ url: "/local-test/" })
    await ada.request({ method: "POST", url: "/local-test/send", payload: { prompt: "Check <the> build.\nThen report." } })
    f.turnOf("prompt-1").not_confirmed = true
    const page = await ada.request({ url: "/local-test/" })
    assert.match(page.body, /<strong>Not confirmed<\/strong> · Check &lt;the&gt; build\./)
    assert.match(page.body, /data-resend="prompt-1"/)
    assert.doesNotMatch((await ben.request({ url: "/local-test/" })).body, /data-resend/)
    const resend = { method: "POST" as const, url: "/local-test/resend", payload: { prompt_id: "prompt-1" }, headers: { accept: "application/json" } }
    assert.equal((await ada.request({ ...resend, headers: { origin: "https://evil.example" } })).statusCode, 403)
    const foreign = await ben.request(resend)
    assert.equal(foreign.statusCode, 409)
    assert.match(foreign.body, /no longer waiting/)
    assert.deepEqual(f.resends, [])
    assert.equal((await ada.request(resend)).statusCode, 202)
    assert.deepEqual(f.resends, ["prompt-1"])
    assert.equal((await ada.request({ ...resend, payload: {} })).statusCode, 400)
  } finally { await f.app.close() }
})

test("#1263 P2 the page serves a picture an answer to this visitor names, and no path a browser sends", async () => {
  const f = await fixture()
  try {
    const ada = f.browser(), ben = f.browser()
    await ada.request({ url: "/local-test/" }); await ben.request({ url: "/local-test/" })
    await ada.request({ method: "POST", url: "/local-test/send", payload: { prompt: "chart" } })
    f.turnOf("prompt-1").images = ["charts/cost.png"]
    const url = "/local-test/workspace-image?prompt_id=prompt-1&image=0"
    const image = await ada.request({ url })
    assert.equal(image.statusCode, 200)
    assert.equal(image.headers["content-type"], "image/png")
    assert.equal(image.headers["x-content-type-options"], "nosniff")
    assert.equal(image.body, "png-bytes")
    assert.equal((await ben.request({ url })).statusCode, 404)
    assert.equal((await f.app.inject(url)).statusCode, 404)
    assert.equal((await ada.request({ url: "/local-test/workspace-image?prompt_id=prompt-1&image=1" })).statusCode, 404)
    for (const query of ["", "?path=charts%2Fcost.png", "?prompt_id=prompt-1&image=-1", "?prompt_id=prompt-1&image=charts%2Fcost.png"]) assert.equal((await ada.request({ url: `/local-test/workspace-image${query}` })).statusCode, 400, query)
  } finally { await f.app.close() }
})

test("AT-25: a trigger takes requests at its route with its methods only; the page stays at the base", async () => {
  const f = await fixture({ route: "/hooks/build", methods: ["POST"], parser: { kind: "json" }, mode: "async" })
  try {
    const fired = await f.app.inject({ method: "POST", url: "/local-test/hooks/build", payload: { ticket: 7 } })
    assert.equal(fired.statusCode, 202)
    assert.deepEqual(f.invocations, [{ ticket: 7 }])
    assert.equal(Buffer.from(f.bodies[0]!.body_base64, "base64").toString(), JSON.stringify({ ticket: 7 }))
    const get = await f.app.inject({ method: "GET", url: "/local-test/hooks/build?prompt=x" })
    assert.equal(get.statusCode, 405)
    assert.equal(get.headers.allow, "POST")
    for (const method of ["PUT", "DELETE", "PATCH"] as const) assert.equal((await f.app.inject({ method, url: "/local-test/hooks/build" })).statusCode, 405)
    assert.equal((await f.app.inject({ method: "POST", url: "/local-test/", payload: { ticket: 1 } })).statusCode, 404)
    assert.equal((await f.app.inject({ method: "POST", url: "/local-test/hooks/other", payload: {} })).statusCode, 404)
    assert.match((await f.app.inject("/local-test/")).body, /initial-conversation/)
    assert.equal(f.invocations.length, 1)
  } finally { await f.app.close() }
})

test("AT-26: path prompt, JSON body, query params and webhook envelope build the input as a publication does", async () => {
  const path = await fixture({ route: "/run", methods: ["GET", "POST"], parser: { kind: "path_template", template: "/run/:prompt" }, mode: "async" })
  try {
    assert.equal((await path.app.inject({ method: "GET", url: "/local-test/run/check%20the%20build" })).statusCode, 202)
    // Path parameters come in an object without a prototype.
    assert.deepEqual(path.invocations, [Object.assign(Object.create(null), { prompt: "check the build" })])
    assert.equal((await path.app.inject({ method: "GET", url: "/local-test/run" })).statusCode, 404)
  } finally { await path.app.close() }
  const query = await fixture({ route: "/", methods: ["GET"], parser: { kind: "query_params" }, mode: "async" })
  try {
    assert.equal((await query.app.inject({ method: "GET", url: "/local-test/?ticket=42&team=core" })).statusCode, 202)
    assert.deepEqual(query.invocations, [{ ticket: "42", team: "core" }])
    assert.equal((await query.app.inject({ method: "POST", url: "/local-test/", payload: {} })).statusCode, 405)
  } finally { await query.app.close() }
  const webhook = await fixture({ route: "/github", methods: ["POST"], parser: { kind: "webhook" }, mode: "async" })
  try {
    const signed = { "content-type": "application/json", "x-hub-signature-256": "sha256=abc" }
    assert.equal((await webhook.app.inject({ method: "POST", url: "/local-test/github?delivery=1", headers: signed, payload: JSON.stringify({ action: "opened" }) })).statusCode, 202)
    const envelope = webhook.invocations[0] as { headers: Record<string, string>; body: unknown; query: unknown }
    assert.equal(envelope.headers["x-hub-signature-256"], "sha256=abc")
    assert.deepEqual(envelope.body, { action: "opened" })
    assert.deepEqual(envelope.query, { delivery: "1" })
    const malformed = await webhook.app.inject({ method: "POST", url: "/local-test/github", headers: { "content-type": "application/json" }, payload: "{nope" })
    assert.equal(malformed.statusCode, 400)
    assert.equal(webhook.invocations.length, 1)
  } finally { await webhook.app.close() }
})

test("AT-27: sync waits for the reply, polling, and answers the reply, the failure or the timeout", async () => {
  const f = await fixture({ route: "/", methods: ["POST"], parser: { kind: "json" }, mode: "sync", sync_timeout_ms: 2_000, poll_ms: 50 })
  try {
    f.replies.push({ status: "pending" }, { status: "pending" }, { status: "completed", text: "The build is green." })
    const started = Date.now()
    const done = await f.app.inject({ method: "POST", url: "/local-test/", payload: { prompt: "status?" } })
    assert.equal(done.statusCode, 200)
    assert.equal(done.json().reply, "The build is green.")
    assert.equal(done.json().status, "completed")
    assert(Date.now() - started >= 100, "it polled twice before the reply")
    f.replies.push({ status: "answered_elsewhere", text: "" })
    const elsewhere = await f.app.inject({ method: "POST", url: "/local-test/", payload: {} })
    assert.equal(elsewhere.statusCode, 200)
    assert.deepEqual([elsewhere.json().status, elsewhere.json().reply], ["answered_elsewhere", "Answered in another conversation."])
    f.replies.push({ status: "failed", message: "The turn was stopped before the agent answered." })
    const failed = await f.app.inject({ method: "POST", url: "/local-test/", payload: {} })
    assert.equal(failed.statusCode, 502)
    assert.match(failed.json().error, /stopped/)
  } finally { await f.app.close() }
  const slow = await fixture({ route: "/", methods: ["POST"], parser: { kind: "json" }, mode: "sync", sync_timeout_ms: 150, poll_ms: 50 })
  try {
    const timeout = await slow.app.inject({ method: "POST", url: "/local-test/", payload: {} })
    assert.equal(timeout.statusCode, 202)
    assert.equal(timeout.json().status, "timeout")
    assert.equal(timeout.json().prompt_id, "prompt-1")
  } finally { await slow.app.close() }
  const async = await fixture({ route: "/", methods: ["POST"], parser: { kind: "json" }, mode: "async" })
  try {
    const accepted = await async.app.inject({ method: "POST", url: "/local-test/", payload: {} })
    assert.equal(accepted.statusCode, 202)
    assert.equal(accepted.json().reply, undefined)
  } finally { await async.app.close() }
})

test("AT-28: a request the input schema refuses is a client error with the kernel's reason", async () => {
  const f = await fixture()
  try {
    f.refuse({ status: "invalid_input", message: "input does not match the input schema: \"ticket\" is a required property" })
    const refused = await f.app.inject({ method: "POST", url: "/local-test/", payload: {}, headers: { accept: "application/json" } })
    assert.equal(refused.statusCode, 400)
    assert.match(refused.json().error, /required property/)
    assert.equal(f.invocations.length, 0)
  } finally { await f.app.close() }
})

test("the trigger page's message box sends its text whatever the route and parser are", async () => {
  const f = await fixture({ route: "/hooks", methods: ["GET"], parser: { kind: "query_params" }, mode: "sync", sync_timeout_ms: 1_000, poll_ms: 50 })
  try {
    const sent = await f.app.inject({ method: "POST", url: "/local-test/send", payload: { prompt: "hello from the page" } })
    assert.equal(sent.statusCode, 202)
    assert.deepEqual(f.invocations, [{ prompt: "hello from the page" }])
    assert.deepEqual(f.bodies, [null])
    assert.equal((await f.app.inject({ method: "POST", url: "/local-test/send", payload: {} })).statusCode, 400)
  } finally { await f.app.close() }
})

test("an offline agent does not use up the gateway's rate limit: every retry is a 503, never a 429", async () => {
  const f = await fixture()
  try {
    f.offline()
    for (let n = 0; n < 6; n++) {
      const response = await f.app.inject({ method: "POST", url: "/local-test/", payload: { prompt: "later" } })
      assert.equal(response.statusCode, 503, `retry ${n}`)
      assert.equal(response.headers["retry-after"], "5")
    }
    for (let n = 0; n < 4; n++) assert.equal((await f.app.inject({ method: "POST", url: "/local-test/send", payload: { prompt: "page" } })).statusCode, 503)
    assert.equal(f.invocations.length, 0)
  } finally { await f.app.close() }
})
