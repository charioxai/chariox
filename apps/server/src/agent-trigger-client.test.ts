import test from "node:test"
import assert from "node:assert/strict"
import { renderTerminalEntriesByTurn } from "@chariox/transcript-view"
import { AgentTriggerClient } from "@chariox/agent-trigger-gateway"
import type { VisitorPage, VisitorTurn } from "@chariox/agent-trigger-gateway/types"
import { visitorConversation } from "./agent-trigger-client.js"
import { orderedEntries, reconcileSnapshot } from "@chariox/agent-trigger-gateway/live"

const turn = (position: number, changes: Partial<VisitorTurn> = {}): VisitorTurn => ({ position, prompt_id: `p${position}`, input: { prompt: `Question ${position}` }, sent_at_ms: position * 100, state: "done", finished_at_ms: position * 100 + 50,
  answers: [{ text: `Answer ${position}`, at_ms: position * 100 + 40 }], answered_elsewhere: false, not_confirmed: false, images: [], new_conversation: false, ...changes })
const page = (turns: VisitorTurn[]): VisitorPage => ({ ingress_id: "desk", agent_id: "agent", agent_alias: "Desk", enabled: true, online: true, takes_visitors: true, turns, next_before: null })
const texts = (turns: VisitorTurn[]) => visitorConversation(page(turns)).entries.map(entry => [entry.role, entry.text])

test("row 1855: a page holds the visitor's requests as they were written and the answers below them", () => {
  assert.deepEqual(texts([turn(1), turn(2, { input: { headers: { host: "x" }, body: { ticket: 7, team: "core" }, query: {} }, answers: [] }), turn(3, { input: {}, answers: [] })]),
    [["user", "Question 1"], ["assistant", "Answer 1"], ["user", "ticket: 7\nteam: core"], ["user", "Empty request"]])
})

test("row 1855: an answer that belongs to another conversation is one plain line, after the text up to there", () => {
  assert.deepEqual(texts([turn(1, { answered_elsewhere: true, answers: [], finished_at_ms: null })]), [["user", "Question 1"], ["assistant", "Answered in another conversation."]])
  assert.deepEqual(texts([turn(1, { answered_elsewhere: true, answers: [{ text: "First.", at_ms: 110 }, { text: "Then this.", at_ms: 120 }] })]),
    [["user", "Question 1"], ["assistant", "First."], ["assistant", "Then this.\n\nAnswered in another conversation."]])
})

test("row 1860: one plain line stands above the first request a new agent gets", () => {
  const conversation = visitorConversation(page([turn(1), turn(2, { new_conversation: true })]))
  assert.deepEqual(conversation.entries.map(entry => entry.role), ["user", "assistant", "assistant", "user", "assistant"])
  const state = { entries: new Map(), turns: new Map() }
  reconcileSnapshot(state, conversation)
  reconcileSnapshot(state, conversation)
  const html = renderTerminalEntriesByTurn(orderedEntries(state), { turns: state.turns, turnActions: false,
    escapeHtml: value => value, renderTranscriptHtml: value => value, renderEntry: entry => `[${entry.text}]` })
  assert.match(html, />Answer 1<[^]*\[A new conversation starts here\. The agent does not know the messages above\.\][^]*\[Question 2\]/)
  assert.equal(html.match(/new conversation/g)!.length, 1)
})

test("row 1855: the page's state is the visitor's own: idle, waiting or working", () => {
  const activity = (...turns: VisitorTurn[]) => visitorConversation(page(turns)).activity
  const waiting = turn(2, { state: "waiting", finished_at_ms: null, answers: [] })
  assert.equal(activity(turn(1)), "idle")
  assert.equal(activity(turn(1), waiting), "waiting")
  assert.equal(activity(turn(1, { state: "working", finished_at_ms: null }), waiting), "working")
})

test("row 1855: a waiting request shows no working time, a stopped one says so, and the page offers no Undo or Fork", () => {
  const conversation = visitorConversation(page([turn(1), turn(2, { state: "stopped", answers: [] }), turn(3, { state: "waiting", finished_at_ms: null, answers: [] })]))
  const html = renderTerminalEntriesByTurn(conversation.entries, { turns: new Map(conversation.turns.map(item => [item.id, item])), turnActions: false,
    escapeHtml: value => value, renderTranscriptHtml: value => value, renderEntry: entry => `[${entry.text}]` })
  assert.match(html, /worked for/)
  assert.match(html, /cancelled after/)
  assert.doesNotMatch(html, /running|data-freeform-turn-action/)
  assert.match(html, /\[Question 3\]/)
})

test("row 1855: unconfirmed requests and pictures of the page are named by the request they belong to", () => {
  const conversation = visitorConversation(page([turn(1, { not_confirmed: true }), turn(2, { images: ["charts/a.png", "b.png"] })]))
  assert.deepEqual(conversation.unconfirmed, [{ prompt_id: "p1", prompt: "Question 1" }])
  assert.deepEqual(conversation.pictures, [{ reference: "charts/a.png", prompt_id: "p2", image: 0 }, { reference: "b.png", prompt_id: "p2", image: 1 }])
})

test("row 1855: every read and action for a page names its visitor to the kernel, and output says only that something changed", async () => {
  const sent: Array<Record<string, unknown>> = []
  let answeredBy = "agent"
  let kernelEvent: (event: { event: string; records?: Array<Record<string, unknown>> }) => void = () => {}
  const png = Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), Buffer.from("chart")])
  const client = new AgentTriggerClient("session", "trigger", {
    async send<T>(request: Record<string, unknown>): Promise<T> {
      sent.push(request)
      const kind = Object.keys(request)[0]!
      return ({ ReadAgentTriggerTranscript: { AgentTriggerTranscript: { page: { ...page([turn(1)]), agent_id: answeredBy } } }, OpenAgentTriggerVisitor: { AgentTriggerVisitorOpened: { visitor: "v" } },
        InvokeAgentTrigger: { AgentTriggerInvoked: { invocation: { status: "accepted", prompt_id: "p1", outcome: "started", visitor: "v" } } },
        ReadAgentTriggerReply: { AgentTriggerReplyRead: { reply: { status: "pending" } } },
        ReadAgentTriggerPicture: { WorkspaceFileContent: { content: { content_base64: png.toString("base64"), truncated: false, size_bytes: png.length } } } } as Record<string, unknown>)[kind] as T
    },
    async subscribeToKernelEvents() {}, onKernelEvent(callback) { kernelEvent = callback; return () => {} }, async close() {},
  })
  await client.conversation("v", 7)
  await client.open(undefined)
  await client.invoke({ prompt: "x" }, null, "v")
  await client.invoke({ prompt: "x" }, null)
  await client.reply("p1", "v")
  await client.resend("p1", "v")
  assert.deepEqual(await client.picture("p1", 0, "v"), { mime: "image/png", bytes: png })
  const trigger = { session_id: "session", trigger_id: "trigger" }
  assert.deepEqual(sent, [
    { ReadAgentTriggerTranscript: { ...trigger, visitor: "v", before: 7 } }, { OpenAgentTriggerVisitor: trigger },
    { InvokeAgentTrigger: { ...trigger, input: { prompt: "x" }, visitor: "v" } }, { InvokeAgentTrigger: { ...trigger, input: { prompt: "x" } } },
    { ReadAgentTriggerReply: { ...trigger, prompt_id: "p1", visitor: "v" } }, { ResendTriggerDelivery: { session_id: "session", prompt_id: "p1", visitor: "v" } },
    { ReadAgentTriggerPicture: { ...trigger, visitor: "v", prompt_id: "p1", image: 0 } },
  ])
  const changes: unknown[][] = []
  client.onChange((...values) => changes.push(values))
  kernelEvent({ event: "terminal_output", records: [{ agent_id: "other", bytes: [1] }] })
  kernelEvent({ event: "terminal_output", records: [{ agent_id: "agent", bytes: [1] }] })
  kernelEvent({ event: "session_snapshot" })
  assert.deepEqual(changes, [[true], [false]])
  answeredBy = "ben's agent"
  await client.conversation("w")
  kernelEvent({ event: "terminal_output", records: [{ agent_id: "agent", bytes: [1] }] })
  kernelEvent({ event: "terminal_output", records: [{ agent_id: "ben's agent", bytes: [1] }] })
  assert.deepEqual(changes.slice(2), [[true], [true]], "every visitor's own agent counts")
})

test("separate HTTP viewers keep separate kernel attachments", async () => {
  const ids: string[] = []
  const kernel = {
    async send<T>(request: unknown): Promise<T> {
      ids.push((request as {AttachToSession: {client_id: string}}).AttachToSession.client_id)
      return {SessionAttached: {attachment: {id: String(ids.length)}}} as T
    },
    async subscribeToKernelEvents() {}, onKernelEvent() { return () => {} }, async close() {},
  }
  await new AgentTriggerClient("session", "trigger", kernel).subscribe()
  await new AgentTriggerClient("session", "trigger", kernel).subscribe()
  assert.equal(new Set(ids).size, 2)
})

test("#1263 P2 workspace image reads share redraws, invalidate on completion and discard late old blobs", async t => {
  const { AgentTriggerImages } = await import("@chariox/agent-trigger-gateway/images")
  const revoked: string[] = []
  t.mock.method(URL, "revokeObjectURL", (src: string) => { revoked.push(src) })
  type Image = Awaited<ReturnType<InstanceType<typeof AgentTriggerImages>["load"]>>
  const pending: Array<(image: Image) => void> = []
  const images = new AgentTriggerImages(() => new Promise(resolve => { pending.push(resolve) }))
  const element = {} as HTMLElement
  const first = images.load(element, "cost.png")
  assert.ok(first === images.load(element, "cost.png"), "concurrent redraws share the read")
  const turn = { id: "turn", agentId: "agent", startedAtMs: 1, lastEntryAtMs: 1, kernelObservedActive: true, expanded: false }
  images.refresh([turn])
  assert.ok(first === images.load(element, "cost.png"), "an open turn does not cause another read")
  images.refresh([{ ...turn, completedAtMs: 2, kernelSettled: true }])
  const second = images.load(element, "cost.png")
  assert.ok(second !== first, "completion starts a new read")
  await Promise.resolve() // A read starts just after load returns.
  assert.equal(pending.length, 2, "one read before and one after the completion")
  pending[0]!({ kind: "loaded", src: "blob:old", sizeBytes: 10 })
  assert.equal((await first).kind, "unavailable")
  pending[1]!({ kind: "loaded", src: "blob:new", sizeBytes: 20 })
  assert.equal((await second).kind, "loaded")
  images.refresh([{ ...turn, completedAtMs: 2, kernelSettled: true }])
  assert.ok(second === images.load(element, "cost.png"), "the unchanged completion reuses its blob")
  images.clear()
  assert.deepEqual(revoked, ["blob:old", "blob:new"])
})
