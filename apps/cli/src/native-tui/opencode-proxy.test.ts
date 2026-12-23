import assert from "node:assert/strict"
import type http from "node:http"
import test, { type TestContext } from "node:test"

import type { RuntimeProviderRun } from "../cli-types.js"
import { LocalIpcError, type LocalIpcClient } from "../ipc.js"
import { hiddenInstructionsEnd, hiddenInstructionsStart } from "./hidden-instructions.js"
import { accountOfAgent } from "./opencode-agent.js"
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
  const changes = () => h.requests.filter((request) => request.UpdateAgentProfile).length
  await send("gpt-6.1-sol")
  assert.equal(changes(), 0)
  await send("another-model")
  await send("another-model")
  assert.equal(changes(), 1)
  const { UpdateAgentProfile: change } = h.requests.find((request) => request.UpdateAgentProfile)
  assert.deepEqual([change.session_id, change.agent_id, change.model, change.clear_effort], ["session", "agent", "openai/another-model", true])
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

test("the copy of a waiting message goes when the message is removed or changed in Chariox", async (t) => {
  const h = await harness(t)
  t.mock.timers.enable({ apis: ["Date"], now: 1_000_000 })
  const cancelled = async () => {
    t.mock.timers.tick(3_000)
    return [...(await (await h.call("GET", "/api/event")).text()).matchAll(/"session.inbox.cancelled","data":\{"sessionID":"ses_1","inboxID":"(\w+)"/g)].map(([, id]) => id)
  }
  assert.deepEqual(await cancelled(), [])
  assert.equal(h.roomReads(), 0, "the room is not read while nothing waits")
  h.busy(true)
  for (const id of ["starts", "removed", "changed", "waits"]) await h.call("POST", `${own}/prompt`, { id: `msg_${id}`, text: `the one that ${id} ` })
  assert.deepEqual(await cancelled(), [])
  const [starts, , changed] = h.prompts.queued_prompts
  h.prompts.active_prompt = starts!
  h.prompts.queued_prompts.splice(0, 2)
  changed!.prompt = "other words"
  assert.deepEqual(await cancelled(), ["msg_removed", "msg_changed"])
  assert.deepEqual(await cancelled(), [], "each copy goes once")
  // The one that started is announced by OpenCode's server; the last is still in the queue.
  h.events.push({ id: "evt_1", created: 5, type: "session.inbox.enqueued",
    data: { inboxID: "msg_kernel", sessionID: "ses_1", item: { type: "user", payload: { text: "the one that starts" } } } })
  assert.deepEqual(await cancelled(), ["msg_starts"])
  h.prompts.queued_prompts.length = 0
  h.events.length = 0
  assert.deepEqual(await cancelled(), ["msg_waits"])
  const reads = h.roomReads()
  assert.deepEqual(await cancelled(), [])
  assert.equal(h.roomReads(), reads, "nor after the last one")
})

test("a message typed while the room is read keeps its copy", async (t) => {
  const h = await harness(t)
  h.busy(true)
  const type = (id: string) => h.call("POST", `${own}/prompt`, { id: `msg_${id}`, text: id })
  await type("first")
  // The room's answer is already made when the second message comes.
  h.whileRoomIsRead(async () => { await type("second") })
  const events = await (await h.call("GET", "/api/event")).text()
  assert.equal(h.roomReads(), 1)
  assert.equal(h.prompts.queued_prompts.length, 2)
  assert.doesNotMatch(events, /session.inbox.cancelled/)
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

test("everything else goes to the kernel that runs the server, with its status and body", async (t) => {
  const h = await harness(t)
  const viewed = await h.call("POST", `${own}/view`, { at: 1 })
  assert.equal(viewed.status, 204)
  const missing = await h.call("GET", "/api/missing?location%5Bdirectory%5D=%2Fwork")
  assert.equal(missing.status, 404)
  assert.deepEqual(await missing.json(), { message: "unknown" })
  await h.call("POST", "/api/rpc/opencode.goal/get")
  // One plain spelling: the kernel judges the address that is meant.
  await h.call("GET", "/api/x/../info")
  assert.deepEqual(h.upstream, [
    `POST ${own}/view {"at":1}`, "GET /api/missing?location%5Bdirectory%5D=%2Fwork", "POST /api/rpc/opencode.goal/get", "GET /api/info",
  ])
})

test("a client that leaves ends its events in the kernel at once", async (t) => {
  const h = await harness(t)
  h.silence()
  const leave = new AbortController()
  const response = await h.call("GET", "/api/event", undefined, leave.signal)
  assert.equal(response.headers.get("content-type"), "text/event-stream")
  leave.abort()
  for (let tries = 0; !h.upstream.includes("events closed"); tries += 1) {
    assert(tries < 100, "the stream was never closed")
    await new Promise((resolve) => setTimeout(resolve, 20))
  }
})

test("events that cannot be read end the client's stream, so that it connects again", async (t) => {
  const h = await harness(t)
  h.refuse(true)
  assert.equal((await h.call("GET", "/api/event")).status, 502)
  h.refuse(false)
  h.events.push({ type: "one" }, { type: "two" })
  const response = await h.call("GET", "/api/event")
  assert.equal(await response.text(), 'data: {"type":"one"}\n\ndata: {"type":"two"}\n\n')
})

test("a restart ends the run of an idle agent, and the window goes on with the next one", async (t) => {
  const h = await harness(t)
  h.silence()
  const reading = await h.call("GET", "/api/event")
  while (!h.reading()) await new Promise((resolve) => setTimeout(resolve, 5))
  h.restart()
  assert.equal(await reading.text(), "")
  h.silence(false)
  const refused = await h.call("GET", "/api/event")
  assert.equal(refused.status, 502)
  assert.match(refused.statusText, /starts with the next message/)
  // Choosing a model and writing need no run; the message starts one, with another number.
  assert.equal((await h.call("POST", `${own}/model`, { model: { providerID: "openai", id: "another-model" } })).status, 204)
  assert.equal((await h.call("POST", `${own}/prompt`, { id: "msg_1", text: "hello again" })).status, 200)
  assert.deepEqual(h.requests.flatMap((request) => Object.keys(request)), ["UpdateAgentProfile", "SubmitPrompt"])
  assert.equal(h.run(), "run-2")
  h.events.push({ type: "after the restart" })
  const events = await (await h.call("GET", "/api/event")).text()
  assert(events.startsWith('data: {"type":"after the restart"}\n\n'))
  assert.match(events, /session\.model\.selected.*another-model/, "the window hears that its choice counts")
  assert.equal((await h.call("GET", own)).status, 200)
})

test("a slow client leaves no listeners behind while the events wait for it", async (t) => {
  const h = await harness(t)
  const warnings: Error[] = []
  const warned = (warning: Error) => warnings.push(warning)
  process.on("warning", warned)
  t.after(() => process.off("warning", warned))
  const large = "x".repeat(4 * 1024 * 1024)
  for (let count = 0; count < 24; count += 1) h.events.push({ type: "large", large })
  const response = await h.call("GET", "/api/event")
  const reader = response.body!.getReader()
  let bytes = 0
  for (let part = await reader.read(); !part.done; part = await reader.read()) bytes += part.value.length
  assert(bytes > 24 * large.length)
  await new Promise((resolve) => setImmediate(resolve))
  assert.deepEqual(warnings.map(({ name }) => name), [])
})

test("a window whose agent has no run after a restart has it started again, in the same conversation", async (t) => {
  const h = await harness(t)
  t.mock.timers.enable({ apis: ["Date"], now: 1_000_000 })
  await h.call("POST", `${own}/model`, { model: { providerID: "openai", id: "another-model", variant: "high" } })
  await h.call("POST", `${own}/prompt`, { id: "msg_1", text: "hello" })
  h.restart()
  const launches = () => h.requests.filter((request) => request.LaunchProviderRun).map((request) => request.LaunchProviderRun)
  const reconnect = async (after: number) => {
    t.mock.timers.tick(after)
    return (await h.call("GET", "/api/event")).status
  }
  h.failLaunch(true)
  assert.deepEqual([await reconnect(0), await reconnect(4_000)], [502, 502])
  assert.equal(launches().length, 0, "the kernel first takes up a working agent itself")
  assert.equal(await reconnect(1_000), 502)
  assert.equal(launches().length, 1)
  assert.deepEqual([await reconnect(1_000), await reconnect(28_000)], [502, 502])
  assert.equal(launches().length, 1, "a start that failed is not repeated each second")
  h.failLaunch(false)
  assert.equal(await reconnect(1_000), 502)
  const [, launch] = launches()
  assert.deepEqual(
    [launch.agent_id, launch.model, launch.variant, launch.provider_session_id, launch.native_tui, launch.account_profile],
    ["agent", "openai/another-model", "high", "ses_1", true, "own-account"],
  )
  h.events.push({ type: "again" })
  assert.equal(await reconnect(1_000), 200)
})

test("the window shows a model chosen in Chariox, and the first model chosen again in the window counts", async (t) => {
  const h = await harness(t)
  t.mock.timers.enable({ apis: ["Date"], now: 1_000_000 })
  const shown = async () => (await (await h.call("GET", own)).json()).data.model
  const send = async (id: string) => {
    await h.call("POST", `${own}/model`, { model: { providerID: "openai", id } })
    assert.equal((await h.call("POST", `${own}/prompt`, { id: `msg_${id}`, text: "hello" })).status, 200)
  }
  const told = async () => {
    t.mock.timers.tick(2_000)
    const frames = (await (await h.call("GET", "/api/event")).text()).split("\n\n").filter(Boolean)
    return frames.map((frame) => JSON.parse(frame.slice(6))).filter(({ type }) => type === "session.model.selected")
      .map(({ data }) => [data.sessionID, `${data.model.providerID}/${data.model.id}`])
  }
  assert.deepEqual(await shown(), { providerID: "openai", id: "gpt-6.1-sol" })
  assert.deepEqual(await told(), [])
  // Not told yet: the window sends the model it still shows, which nobody chose there.
  h.agent.model = "openai/chosen-in-chariox"
  await send("gpt-6.1-sol")
  assert.equal(h.agent.model, "openai/chosen-in-chariox")
  assert.deepEqual(await told(), [["ses_1", "openai/chosen-in-chariox"]])
  assert.deepEqual(await told(), [])
  // The server names it with the message as well; the window hears it once.
  h.events.splice(0, h.events.length, { type: "session.model.selected", data: { sessionID: "ses_1", model: { providerID: "openai", id: "chosen-in-chariox" } } })
  assert.deepEqual(await told(), [])
  h.events.splice(0, 1)
  assert.deepEqual(await shown(), { providerID: "openai", id: "chosen-in-chariox" })
  await send("gpt-6.1-sol")
  assert.equal(h.agent.model, "openai/gpt-6.1-sol", "now it is a choice")
  assert.deepEqual(await told(), [["ses_1", "openai/gpt-6.1-sol"]])
})

test("a view of the conversation and an event that cross never make an older model a choice", async (t) => {
  const h = await harness(t)
  t.mock.timers.enable({ apis: ["Date"], now: 1_000_000 })
  const read = async (path: string) => {
    t.mock.timers.tick(2_000)
    return (await h.call("GET", path)).text()
  }
  h.agent.model = "openai/first-change"
  assert.match(await read(own), /first-change/)
  h.agent.model = "openai/second-change"
  // The window shows one of the two older ones, whichever arrived last.
  for (const id of ["first-change", "gpt-6.1-sol"]) {
    await h.call("POST", `${own}/model`, { model: { providerID: "openai", id } })
    assert.equal((await h.call("POST", `${own}/prompt`, { id: `msg_${id}`, text: "hello" })).status, 200)
    assert.equal(h.agent.model, "openai/second-change")
  }
  // The view said it already, but an older event may have come after it: the stream has the last word.
  assert.match(await read(own), /second-change/)
  assert.match(await read("/api/event"), /session\.model\.selected.*second-change/)
})

test("the start after a restart keeps a model chosen in Chariox meanwhile", async (t) => {
  const h = await harness(t)
  t.mock.timers.enable({ apis: ["Date"], now: 1_000_000 })
  await h.call("GET", own)
  h.restart()
  Object.assign(h.agent, { model: "openai/chosen-in-chariox", effort: "high" })
  assert.equal((await h.call("GET", "/api/event")).status, 502)
  t.mock.timers.tick(5_000)
  assert.equal((await h.call("GET", "/api/event")).status, 502)
  while (!h.run()) await new Promise((resolve) => setImmediate(resolve))
  assert.deepEqual([h.agent.model, h.agent.effort, h.agent.account_profile], ["openai/chosen-in-chariox", "high", "default"])
  assert.deepEqual((await (await h.call("GET", own)).json()).data.model, { providerID: "openai", id: "chosen-in-chariox", variant: "high" })
})

test("an agent on the default account keeps its window when a model change writes the account's own id", async (t) => {
  const h = await harness(t)
  t.mock.timers.enable({ apis: ["Date"], now: 1_000_000 })
  await h.call("GET", own)
  assert.equal(h.agent.account_profile, undefined)
  const send = async (id: string, text: string) => {
    await h.call("POST", `${own}/model`, { model: { providerID: "openai", id } })
    return (await h.call("POST", `${own}/prompt`, { id: `msg_${text}`, text })).status
  }
  assert.equal(await send("another-model", "first"), 200)
  assert.equal(h.agent.account_profile, "own-account")
  assert.equal(await send("another-model", "second"), 200)
  h.agent.model = "openai/chosen-in-chariox"
  t.mock.timers.tick(2_000)
  assert.match(await (await h.call("GET", "/api/event")).text(), /chosen-in-chariox/)
  h.restart()
  for (const after of [0, 5_000]) {
    t.mock.timers.tick(after)
    assert.equal((await h.call("GET", "/api/event")).status, 502)
  }
  while (!h.run()) await new Promise((resolve) => setImmediate(resolve))
  assert.equal(h.agent.model, "openai/chosen-in-chariox")
  assert.equal(await send("chosen-in-chariox", "third"), 200)
})

for (const [what, change] of [["provider", { provider: "claude", model: "opus" }], ["account", { account_profile: "other-account" }]] as const) {
  test(`an agent that got another ${what} in Chariox keeps it, and the window says so`, async (t) => {
    const h = await harness(t)
    t.mock.timers.enable({ apis: ["Date"], now: 1_000_000 })
    await h.call("GET", own)
    h.restart()
    Object.assign(h.agent, change)
    const changed = { ...h.agent }
    for (const after of [0, 5_000, 30_000]) {
      t.mock.timers.tick(after)
      assert.equal((await h.call("GET", "/api/event")).status, 502)
    }
    await h.call("POST", `${own}/model`, { model: { providerID: "openai", id: "another-model" } })
    const refused = await h.call("POST", `${own}/prompt`, { id: "msg_1", text: "hello" })
    assert.equal(refused.status, 409)
    assert.match(refused.statusText, /another provider or account; go on with it in Chariox/)
    assert.deepEqual(h.requests, [], "nothing is started, changed or sent")
    assert.deepEqual(h.agent, changed)
  })
}

async function harness(t: TestContext) {
  const events: unknown[] = []
  let refused = false
  const upstream: string[] = []
  const hidden = `visible ${hiddenInstructionsStart}secret words${hiddenInstructionsEnd}`
  /** The agent's run in the kernel; a restart ends it, the next message starts another one. */
  let kernelRun: string | null = "run-1"
  const run = {
    id: "run-1", session_id: "session", agent_instance_id: "agent", provider: "opencode",
    account_profile: "copy-on-the-other-machine", state: "Running", model: "openai/gpt-6.1-sol", provider_session_id: "ses_1",
  } as RuntimeProviderRun
  /**
   * What Chariox and the window both change; a start writes its own values back, as in the kernel.
   * It is on the default account, so the kernel names none until the profile changes.
   */
  const agent: Record<string, unknown> = { id: "agent", provider: "opencode", model: run.model, effort: null }
  const requests: any[] = []
  let silent = false
  let launchFails = false
  let busy = false
  let roomReads = 0
  let whileRoomIsRead = async () => {}
  const prompts: { active_prompt: { id: string; prompt: string } | null; queued_prompts: { id: string; prompt: string }[] } = { active_prompt: null, queued_prompts: [] }
  let restarted = false
  let wake: (() => void) | null = null
  /** The kernel with OpenCode's server behind it. */
  const server = async (request: any) => {
    const { operation, ...of } = request
    assert.deepEqual(of, { session_id: "session", agent_id: "agent" }, "no request names a run, which a restart replaces")
    if (!kernelRun) {
      throw new LocalIpcError("handle kernel response", "OpenCode is not running for this agent; it starts with the next message", "native_provider_not_running")
    }
    if (operation.operation === "request") {
      upstream.push(`${operation.method} ${operation.path}${operation.body === undefined ? "" : ` ${JSON.stringify(operation.body)}`}`)
      if (operation.path.endsWith("/view")) return { result: "response", status: 204, body: "" }
      if (operation.path.startsWith("/api/missing")) return { result: "response", status: 404, body: "{\"message\":\"unknown\"}" }
      return { result: "response", status: 200, body: JSON.stringify({ data: operation.path === own ? { id: "ses_1" } : [{ text: hidden }] }) }
    }
    if (operation.operation === "open_events") return { result: "events_opened", stream_id: "stream" }
    assert.equal(operation.stream_id, "stream")
    if (operation.operation === "close_events") {
      upstream.push("events closed")
      wake?.()
      return { result: "events_closed" }
    }
    assert(operation.wait_ms < 5_000, "the kernel client repeats a request it waits 5 s for")
    if (silent) {
      await new Promise<void>((resolve) => { wake = resolve })
      if (restarted) throw new Error("the kernel restarted")
      return { result: "events", events: [], next: operation.after, ended: true }
    }
    // One event with each read, as the kernel hands them out while they arrive.
    const shown = events.length ? events : [{ type: "message", text: hidden }]
    const event = shown[operation.after]
    return { result: "events", events: event ? [`data: ${JSON.stringify(event)}`] : [], next: operation.after + (event ? 1 : 0), ended: !event }
  }
  const client = { send: async (request: any) => {
    if (request.ListProviderAccountProfiles) {
      const profile = (provider: string, profile_id: string, is_default: boolean) => ({ provider, profile_id, is_default })
      return { ProviderAccountProfilesListed: { profiles: [profile("claude", "claude-account", true), profile("opencode", "other-account", false), profile("opencode", "own-account", true)] } }
    }
    if (request.NativeProviderServer) {
      if (refused) throw new Error("the machine that runs this agent could not be reached")
      return { NativeProviderServer: { result: await server(request.NativeProviderServer) } }
    }
    if (request.ListAgents) return { AgentsListed: { agents: [{ id: "somebody-else", provider: "claude" }, { ...agent }] } }
    if (request.GetSessionState) {
      roomReads += 1
      const read = structuredClone(prompts)
      await whileRoomIsRead()
      return { SessionState: { session: { prompt_states: { agent: read } } } }
    }
    requests.push(request)
    if (request.UpdateAgentProfile) {
      const { model, effort } = request.UpdateAgentProfile
      Object.assign(agent, { model, effort, account_profile: "own-account" })
      return { AgentProfileUpdated: {} }
    }
    if (request.LaunchProviderRun) {
      if (launchFails) throw new Error("no OpenCode here")
      kernelRun = "run-2"
      const { provider, account_profile, model, variant } = request.LaunchProviderRun
      Object.assign(agent, { provider, account_profile, model, effort: variant || null })
      return { ProviderRunLaunchAccepted: { provider_run: { ...run, id: kernelRun } } }
    }
    if (refused) throw new Error("refused")
    if (request.SubmitPrompt) kernelRun ??= "run-2"
    if (request.SubmitPrompt && busy) {
      const prompt = { id: `prompt-${requests.length}`, prompt: request.SubmitPrompt.prompt }
      prompts.queued_prompts.push(prompt)
      return { PromptSubmitted: { outcome: { Queued: { prompt: { id: prompt.id } } } } }
    }
    return { PromptSubmitted: {} }
  } } as unknown as LocalIpcClient
  const proxy = await startOpenCodeProxy({
    password: "made-up", client,
    sessionId: "session", attachmentId: "attachment", agentId: "agent", inlineLocalAttachments: false, debug: () => {},
  })
  proxy.bindProviderRun(run, await accountOfAgent(client, "session", "agent", run))
  t.after(() => new Promise<void>((resolve) => { proxy.server.close(() => resolve()); proxy.server.closeAllConnections() }))
  const url = (path: string) => `http://127.0.0.1:${port(proxy.server)}${path}`
  return {
    requests, upstream, url, events, agent, prompts,
    busy: (value: boolean) => { busy = value },
    roomReads: () => roomReads,
    whileRoomIsRead: (run: () => Promise<void>) => { whileRoomIsRead = run },
    refuse: (value: boolean) => { refused = value },
    silence: (value = true) => { silent = value },
    restart: () => { restarted = true; kernelRun = null; wake?.() },
    run: () => kernelRun,
    failLaunch: (value: boolean) => { launchFails = value },
    reading: () => wake !== null,
    call: (method: string, path: string, body?: unknown, signal?: AbortSignal) => fetch(url(path), {
      method,
      headers: { authorization: `Basic ${btoa("opencode:made-up")}`, "content-type": "application/json" },
      ...(signal ? { signal } : {}),
      ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    }),
  }
}

function port(server: http.Server): number {
  const address = server.address()
  assert(address && typeof address !== "string")
  return address.port
}
