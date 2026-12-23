import assert from "node:assert/strict"
import http from "node:http"
import { once } from "node:events"
import test, { type TestContext } from "node:test"

import type { RuntimeProviderRun } from "../cli-types.js"
import type { LocalIpcClient } from "../ipc.js"
import { hiddenInstructionsEnd, hiddenInstructionsStart } from "./hidden-instructions.js"
import { startOpenCodeProxy } from "./opencode-proxy.js"

const own = "/api/session/ses_1"

test("only the client that knows the password reaches OpenCode through the proxy", async (t) => {
  const h = await harness(t)
  for (const authorization of [undefined, "", "Basic b3BlbmNvZGU6b3RoZXI=", "Bearer made-up"]) {
    const response = await fetch(h.url("/api/info"), authorization === undefined ? {} : { headers: { authorization } })
    assert.equal(response.status, 401)
  }
  assert.deepEqual(h.upstream, [])
  assert.equal((await h.call("GET", "/api/info")).status, 200)
  assert.deepEqual(h.upstream, ["GET /api/info"])
})

test("MP-08 MP-10 MP-11 the client starts with the agent's model, and a later choice of the person counts", async (t) => {
  const h = await harness(t)
  assert.deepEqual((await (await h.call("GET", own)).json()).data.model, { providerID: "openai", id: "gpt-6.1-sol" })
  const send = async (id: string) => {
    assert.equal((await h.call("POST", `${own}/model`, { model: { providerID: "openai", id } })).status, 204)
    const answer = await h.call("POST", `${own}/prompt`, { id: "msg_1", text: "read public docs", files: [], agents: [], delivery: "steer" })
    assert.equal(answer.status, 200)
    const { data } = await answer.json()
    assert.equal(data.id, "msg_1")
    assert.equal(data.sessionID, "ses_1")
    assert.equal(data.payload.text, "read public docs")
  }
  const changes = () => h.requests.filter((request) => request.UpdateProviderRunSelection).length
  await send("gpt-6.1-sol")
  assert.equal(changes(), 0)
  await send("another-model")
  await send("another-model")
  assert.equal(changes(), 1)
  assert.equal(h.requests.filter((request) => request.SubmitPrompt).length, 3)
  assert.deepEqual(h.upstream, [`GET ${own}`], "prompts and model choices reach OpenCode through the kernel")
})

test("a prompt's files go to the kernel with their name and kind", async (t) => {
  const h = await harness(t)
  await h.call("POST", `${own}/prompt`, { id: "msg_1", text: "what is this?", files: [{ uri: "data:image/png;base64,AAAA", name: "lamp.png" }] })
  const sent = JSON.stringify(h.requests.find((request) => request.SubmitPrompt))
  assert.match(sent, /data:image\/png;base64,AAAA/)
  assert.match(sent, /"image\/png"/)
  assert.match(sent, /lamp\.png/)
})

test("stop and the choice of an OpenCode agent stay with the kernel", async (t) => {
  const h = await harness(t)
  assert.deepEqual(await (await h.call("POST", `${own}/interrupt?resume=true`)).json(), { interrupted: true })
  assert.equal(h.requests.filter((request) => request.CancelActivePrompt).length, 1)
  assert.equal((await h.call("POST", `${own}/agent`, { agent: "build" })).status, 204)
  for (const action of ["prompt", "model", "agent", "interrupt"]) {
    assert.equal((await h.call("POST", `/api/session/ses_other/${action}`, {})).status, 409)
  }
  assert.deepEqual(h.upstream, [])
})

test("hidden instructions never reach the client, in answers and in events", async (t) => {
  const h = await harness(t)
  for (const route of [`${own}/message`, "/api/event"]) {
    const text = await (await h.call("GET", route)).text()
    assert.match(text, /visible/)
    assert.doesNotMatch(text, /secret words/)
  }
})

test("the client's own copy of a typed message goes when the kernel's message arrives", async (t) => {
  const h = await harness(t)
  const enqueued = (inboxID: string, text: string, sessionID = "ses_1") => ({
    id: `evt_${inboxID}`, created: 5, type: "session.inbox.enqueued",
    data: { inboxID, sessionID, item: { type: "user", payload: { text }, delivery: "queue" } },
  })
  const read = async () => (await (await h.call("GET", "/api/event")).text()).split("\n\n").filter(Boolean)
    .map((frame) => JSON.parse(frame.replace(/^data: /, ""))).map((event) => [event.type, event.data.inboxID])
  await h.call("POST", `${own}/prompt`, { id: "msg_typed", text: "read public docs" })
  await h.call("POST", `${own}/prompt`, { id: "msg_again", text: "read public docs" })
  h.events.push(
    enqueued("msg_other", "from somebody else"),
    enqueued("msg_foreign", "read public docs", "ses_other"),
    enqueued("msg_kernel", "read public docs"),
  )
  const expected = [
    ["session.inbox.enqueued", "msg_other"],
    ["session.inbox.enqueued", "msg_foreign"],
    ["session.inbox.cancelled", "msg_typed"],
    ["session.inbox.enqueued", "msg_kernel"],
  ]
  assert.deepEqual(await read(), expected)
  assert.deepEqual(await read(), expected, "a second reader sees the same")
  h.events.splice(0, 3, enqueued("msg_kernel_2", "read public docs"))
  assert.deepEqual(await read(), [["session.inbox.cancelled", "msg_again"], ["session.inbox.enqueued", "msg_kernel_2"]])
})

test("a refused message is not mistaken for a later one with the same words", async (t) => {
  const h = await harness(t)
  h.refuse(true)
  assert.equal((await h.call("POST", `${own}/prompt`, { id: "msg_refused", text: "hello" })).status, 502)
  h.refuse(false)
  await h.call("POST", `${own}/prompt`, { id: "msg_later", text: "hello" })
  h.events.push({ id: "evt_1", created: 5, type: "session.inbox.enqueued",
    data: { inboxID: "msg_kernel", sessionID: "ses_1", item: { type: "user", payload: { text: "hello" } } } })
  const text = await (await h.call("GET", "/api/event")).text()
  assert.match(text, /"session.inbox.cancelled","data":\{"sessionID":"ses_1","inboxID":"msg_later"\}/)
  assert.doesNotMatch(text, /msg_refused/)
})

async function harness(t: TestContext) {
  const events: unknown[] = []
  let refused = false
  const upstreamRequests: string[] = []
  const hidden = `visible ${hiddenInstructionsStart}secret words${hiddenInstructionsEnd}`
  const upstream = http.createServer((request, response) => {
    upstreamRequests.push(`${request.method} ${request.url}`)
    if (request.url === "/api/event") {
      response.writeHead(200, { "content-type": "text/event-stream" })
      const shown = events.length ? events : [{ type: "message", text: hidden }]
      response.end(shown.map((event) => `data: ${JSON.stringify(event)}\n\n`).join(""))
      return
    }
    response.setHeader("content-type", "application/json")
    response.end(JSON.stringify({ data: request.url === own ? { id: "ses_1" } : [{ text: hidden }] }))
  })
  upstream.listen(0, "127.0.0.1")
  await once(upstream, "listening")
  let run = {
    id: "run", session_id: "session", agent_instance_id: "agent", provider: "opencode",
    state: "Running", model: "openai/gpt-6.1-sol", provider_session_id: "ses_1",
  } as RuntimeProviderRun
  const requests: any[] = []
  const proxy = await startOpenCodeProxy({
    upstreamBaseUrl: `http://127.0.0.1:${port(upstream)}`, password: "made-up",
    sessionId: "session", attachmentId: "attachment", agentId: "agent", inlineLocalAttachments: false, debug: () => {},
    client: { send: async (request: any) => {
      requests.push(request)
      if (request.GetProviderRun) return { ProviderRun: { provider_run: run } }
      if (request.UpdateProviderRunSelection) {
        run = { ...run, model: request.UpdateProviderRunSelection.model }
        return { ProviderRunSelectionUpdated: { provider_run: run } }
      }
      if (refused) throw new Error("refused")
      return { PromptSubmitted: {} }
    } } as unknown as LocalIpcClient,
  })
  proxy.bindProviderRun(run)
  t.after(async () => {
    for (const server of [proxy.server, upstream]) await new Promise<void>((resolve) => server.close(() => resolve()))
  })
  const url = (path: string) => `http://127.0.0.1:${port(proxy.server)}${path}`
  return {
    requests, upstream: upstreamRequests, url, events,
    refuse: (value: boolean) => { refused = value },
    call: (method: string, path: string, body?: unknown) => fetch(url(path), {
      method,
      headers: { authorization: `Basic ${btoa("opencode:made-up")}`, "content-type": "application/json" },
      ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    }),
  }
}

function port(server: http.Server): number {
  const address = server.address()
  assert(address && typeof address !== "string")
  return address.port
}
