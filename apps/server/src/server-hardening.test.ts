import assert from "node:assert/strict"
import test from "node:test"
import type { FastifyReply, FastifyRequest } from "fastify"

import type { TriggerAdmission } from "./agent-trigger-admission.js"
import { invokeAgentTrigger } from "./hosted-agent-trigger-invoke.js"
import { buildHostedAgentTriggerServer } from "./hosted-agent-trigger-server.js"
import { configurePublicationCallerClaimsRuntimeForTests } from "./publication-caller-claims.js"
import { installHumanHttpRoutes } from "./publication-human-http.js"
import type { WorkflowPublicationConfig } from "./publication-types.js"

test("buildHostedAgentTriggerServer rejects open-redirect or malformed signInPath values", () => {
  const admission: TriggerAdmission = {
    forwardedHeaders: [],
    admit: async () => ({ status: 401, headers: {}, cookies: [] }),
  }
  for (const bad of ["//evil.example/login", "https://evil.example/login", "login", "/login?next=1", "/login#frag", "/login\r\nX-Inject: 1"]) {
    assert.throws(
      () => buildHostedAgentTriggerServer({ publicOrigin: "https://triggers.example", admission, signInPath: bad }),
      /signInPath|root-relative/i,
      `expected rejection for ${bad}`,
    )
  }
})

test("buildHostedAgentTriggerServer preserves Set-Cookie headers across repeated admission calls and clamps invalid error statusCode", async t => {
  let calls = 0
  const admission: TriggerAdmission = {
    forwardedHeaders: ["cookie"],
    admit: async () => {
      calls++
      return {
        status: 200,
        headers: {},
        cookies: calls === 1 ? ["session=s1; Path=/; HttpOnly"] : calls === 2 ? ["csrf=c2; Path=/; HttpOnly"] : [],
        value: {
          deployment: { id: "dep-1", kernelId: "k1", sessionId: "s1", triggerId: "t1" },
          bootstrap: { relayUrl: "wss://relay.example", token: "tok", kernelKey: "kk" } as never,
        },
      }
    },
  }
  const app = buildHostedAgentTriggerServer({
    publicOrigin: "https://triggers.example",
    admission,
    connect: async (_kernelId, bootstrap) => {
      await bootstrap("thumbprint-1")
      return {
        send: async (req: unknown) => {
          const r = req as Record<string, unknown>
          if ("ReadAgentTriggerHttpOptions" in r) {
            return { AgentTriggerHttpOptionsRead: { enabled: true, options: { route: "/", methods: ["POST"], parser: { kind: "json" }, mode: "async" } } } as never
          }
          if ("InvokeAgentTrigger" in r) {
            return { AgentTriggerInvoked: { invocation: { status: "accepted", prompt_id: "p1", outcome: "queued" } } } as never
          }
          throw new Error("unexpected request")
        },
        close: async () => {},
      } as never
    },
  })
  t.after(() => app.close())

  const res = await app.inject({
    method: "POST",
    url: "/agent-triggers/dep-1/",
    headers: { "content-type": "application/json" },
    payload: JSON.stringify({ hello: "world" }),
  })
  assert.equal(res.statusCode, 202)
  const setCookie = res.headers["set-cookie"]
  const cookies = Array.isArray(setCookie) ? setCookie : setCookie ? [setCookie] : []
  assert.ok(cookies.some(c => c.startsWith("session=s1")), `missing first Set-Cookie: ${JSON.stringify(cookies)}`)
  assert.ok(cookies.some(c => c.startsWith("csrf=c2")), `missing second Set-Cookie: ${JSON.stringify(cookies)}`)

  // Invalid non-HTTP error statusCode (e.g. 200 or 999) in setErrorHandler must fall back to 503 instead of crashing or returning 200.
  const badStatusApp = buildHostedAgentTriggerServer({
    publicOrigin: "https://triggers.example",
    admission: {
      forwardedHeaders: [],
      admit: async () => { throw Object.assign(new Error("boom"), { statusCode: 200 }) },
    },
  })
  t.after(() => badStatusApp.close())
  const errRes = await badStatusApp.inject({ method: "GET", url: "/agent-triggers/dep-1/" })
  assert.equal(errRes.statusCode, 503)
})

test("invokeAgentTrigger tolerates kernel.close() failure after reply and rejects non-HTTP error statusCode", async () => {
  const sent: { code: number; body: unknown; headers: Record<string, string> } = { code: 200, body: null, headers: {} }
  const makeReply = () => {
    const reply = {
      code(c: number) { sent.code = c; return reply },
      header(k: string, v: string) { sent.headers[k.toLowerCase()] = v; return reply },
      type(v: string) { sent.headers["content-type"] = v; return reply },
      send(b: unknown) { sent.body = b; return b },
    }
    return reply as unknown as FastifyReply
  }

  // 1. kernel.close() throwing after invocation succeeds must NOT turn a completed invocation into an unhandled rejection / 503.
  const okReq = {
    method: "POST",
    url: "/agent-triggers/dep-1/?a=1",
    query: { a: "1" },
    headers: { "content-type": "application/json" },
    body: Buffer.from(JSON.stringify({ x: 1 }), "utf8"),
  } as unknown as FastifyRequest

  await invokeAgentTrigger(
    okReq,
    makeReply(),
    { kernelId: "k1", sessionId: "s1", triggerId: "t1" },
    "/agent-triggers/dep-1/",
    "",
    async () => ({
      send: async <T>(req: unknown): Promise<T> => {
        const r = req as Record<string, unknown>
        if ("ReadAgentTriggerHttpOptions" in r) {
          return { AgentTriggerHttpOptionsRead: { enabled: true, options: { route: "/", methods: ["POST"], parser: { kind: "json" }, mode: "async" } } } as T
        }
        return { AgentTriggerInvoked: { invocation: { status: "accepted", prompt_id: "p1", outcome: "queued" } } } as T
      },
      close: async () => { throw new Error("relay close race") },
    }),
    () => true,
  )
  assert.equal(sent.code, 202)

  // 2. Non-HTTP error statusCode (e.g. 200) must fall back to 503 instead of returning 200 on failure.
  sent.code = 200
  sent.body = null
  await invokeAgentTrigger(
    okReq,
    makeReply(),
    { kernelId: "k1", sessionId: "s1", triggerId: "t1" },
    "/agent-triggers/dep-1/",
    "",
    async () => { throw Object.assign(new Error("bogus status"), { statusCode: 200 }) },
    () => true,
  )
  assert.equal(sent.code, 503)
})

test("installHumanHttpRoutes does not allow protocol-relative //host/health auth bypass or crash on malformed URLs, and skips SSE writes on destroyed sockets", async (t) => {
  configurePublicationCallerClaimsRuntimeForTests({
    deploymentId: "deployment",
    environmentId: "environment",
    secret: "hardening-test-secret-0123456789",
    now: () => new Date("2026-10-05T14:17:00Z"),
  })
  t.after(() => configurePublicationCallerClaimsRuntimeForTests(undefined))
  type PreHandler = (req: { headers: Record<string, string | string[] | undefined>; method: string; params?: unknown; url: string }, reply: unknown) => Promise<unknown>
  type GetHandler = (req: { headers: Record<string, string | string[] | undefined>; method: string; params?: unknown; url: string }, reply: unknown) => Promise<unknown>
  let preHandler: PreHandler | undefined
  const getRoutes = new Map<string, GetHandler>()

  const publication: WorkflowPublicationConfig = {
    publication_id: "pub-1",
    workflow_id: "wf-1",
    session_id: "sess-1",
    transport: "human_http",
    poll_ms: Number.NaN,
    sync_timeout_ms: 10,
  } as unknown as WorkflowPublicationConfig

  installHumanHttpRoutes({
    addHook: (_name, fn) => { preHandler = fn as PreHandler },
    get: (path, fn) => { getRoutes.set(path, fn as GetHandler) },
  }, publication)
  assert.ok(preHandler)

  // 1. Protocol-relative //attacker.example/health must NOT bypass caller auth!
  let status = 200
  let payload: unknown = null
  const makeReply = () => {
    const r = {
      code(c: number) { status = c; return r },
      headers() { return r },
      type() { return r },
      send(b: unknown) { payload = b; return r },
      hijack() {},
      raw: { destroyed: false, writeHead() {}, write() {}, end() {} },
    }
    return r
  }
  await preHandler!({ headers: {}, method: "GET", url: "//attacker.example/health" }, makeReply())
  assert.notEqual(status, 200, "protocol-relative //attacker.example/health must not bypass caller authorization")
  assert.ok(payload !== null)

  // 2. Malformed URL like http://[::invalid must not throw ERR_INVALID_URL out of preHandler
  status = 200
  payload = null
  await preHandler!({ headers: {}, method: "GET", url: "http://[::invalid" }, makeReply())
  assert.notEqual(status, 200, "malformed URL must be rejected cleanly by auth, not crash preHandler")

  // 3. Destroyed SSE socket must never receive timeout/error writes or end()
  configurePublicationCallerClaimsRuntimeForTests(null)
  const runEvents = getRoutes.get("/.well-known/chariox/publication/runs/:workflowRunId/events")
  assert.ok(runEvents)
  const writes: string[] = []
  let ended = false
  await runEvents!(
    { headers: {}, method: "GET", params: { workflowRunId: "run-1" }, url: "/.well-known/chariox/publication/runs/run-1/events" },
    {
      code() { return this },
      headers() { return this },
      type() { return this },
      send() {},
      hijack() {},
      raw: {
        destroyed: true,
        writeHead() {},
        write(chunk: string) { writes.push(chunk) },
        end() { ended = true },
      },
    },
  )
  assert.deepEqual(writes, [], "destroyed SSE socket must not receive writes")
  assert.equal(ended, false, "destroyed SSE socket must not have end() called")
})
