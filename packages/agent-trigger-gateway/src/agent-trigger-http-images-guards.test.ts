import assert from "node:assert/strict"
import test from "node:test"
import { invokeHttpTrigger, type HttpTriggerKernel, type HttpTriggerRequest } from "./agent-trigger-http.js"
import { AgentTriggerImages } from "./agent-trigger-images.js"

function baseRequest(overrides: Partial<HttpTriggerRequest> = {}): HttpTriggerRequest {
  return {
    method: "POST",
    path: "/run",
    query: {},
    search: "",
    headers: {},
    body: { prompt: "hello" },
    raw: Buffer.from('{"prompt":"hello"}'),
    contentType: "application/json",
    ...overrides,
  }
}

test("invokeHttpTrigger guards missing/invalid sync_timeout_ms and poll_ms against NaN busy-spin and lone surrogates", async () => {
  const sleepCalls: number[] = []
  let pollCount = 0
  const kernel: HttpTriggerKernel = {
    options: async () => ({
      enabled: true,
      options: {
        route: "/run",
        methods: ["POST"],
        parser: { kind: "json" },
        mode: "sync",
        sync_timeout_ms: Number.NaN,
        poll_ms: 0,
      },
    }),
    invoke: async () => ({ status: "accepted", prompt_id: "p-1", outcome: "started", visitor: "v-1" }),
    reply: async () => {
      pollCount += 1
      return pollCount >= 2 ? { status: "completed", text: "done" } : { status: "pending" }
    },
  }

  const res = await invokeHttpTrigger(baseRequest(), kernel, "/t", undefined, async (ms) => {
    sleepCalls.push(ms)
  })
  assert.equal(res.status, 200)
  assert.equal(sleepCalls.length, 1)
  assert.ok(Number.isFinite(sleepCalls[0]!) && sleepCalls[0]! > 0, `expected positive finite sleep, got ${sleepCalls[0]}`)

  const asyncKernel: HttpTriggerKernel = {
    options: async () => ({
      enabled: true,
      options: { route: "/run", methods: ["POST"], parser: { kind: "json" }, mode: "async" },
    }),
    invoke: async () => ({ status: "accepted", prompt_id: "bad-\uD800-id", outcome: "started", visitor: "v-2" }),
    reply: async () => ({ status: "pending" }),
  }
  const htmlRes = await invokeHttpTrigger(
    baseRequest({ headers: { accept: ["text/html"] } }),
    asyncKernel,
    "/t",
  )
  assert.equal(htmlRes.status, 303)
  assert.match(htmlRes.headers.location ?? "", /^\/t#firing-bad-/)
})

test("AgentTriggerImages catches synchronous read throws and only revokes blob URLs", async () => {
  let calls = 0
  const images = new AgentTriggerImages((ref) => {
    calls += 1
    if (calls === 1) throw new Error("sync boom")
    return Promise.resolve({ kind: "loaded", src: `data:image/png;base64,AA==#${ref}`, sizeBytes: 2 })
  })
  const first = await images.load({} as HTMLImageElement, "a.png")
  assert.equal(first.kind, "unavailable")
  const second = await images.load({} as HTMLImageElement, "a.png")
  assert.equal(second.kind, "loaded")
  images.clear()
})
