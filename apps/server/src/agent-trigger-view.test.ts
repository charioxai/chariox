import test from "node:test"
import assert from "node:assert/strict"
import type { VisitorTurn } from "@chariox/agent-trigger-gateway/types"
import { visitorConversation } from "./agent-trigger-client.js"

// Row 2091: a public page reads again every second. These are the few parts of a document it touches.
type Listener = (event: { preventDefault(): void }) => unknown
class Part {
  drawn = 0; textContent = ""; value = ""; hidden = false; disabled = false
  scrollHeight = 0; scrollTop = 0; clientHeight = 0
  readonly listeners = new Map<string, Listener>()
  #html = ""
  get innerHTML() { return this.#html }
  set innerHTML(html: string) { this.#html = html; this.drawn += 1 }
  querySelectorAll() { return [] }
  addEventListener(kind: string, listener: Listener) { this.listeners.set(kind, listener) }
}

async function openPage(send: (prompt: string) => Promise<string>) {
  const parts = new Map<string, Part>()
  const part = (name: string) => parts.get(name) ?? parts.set(name, new Part()).get(name)!
  Object.assign(globalThis, { document: { querySelector: part, querySelectorAll: () => [], title: "" }, window: { addEventListener() {} } })
  const { showTriggerPage } = await import("@chariox/agent-trigger-gateway/view")
  const view = showTriggerPage({ earlier: async () => { throw Error("not asked") }, picture: async () => null, resend: async () => {}, send })
  const submit = async (words: string) => { part("#prompt").value = words; await part("form").listeners.get("submit")!({ preventDefault() {} }) }
  return { view, part, submit }
}
const page = (...turns: VisitorTurn[]) => visitorConversation({ ingress_id: "desk", agent_id: "agent", agent_alias: "Desk", enabled: true, online: true, takes_visitors: true, turns, next_before: null })
const turn = (changes: Partial<VisitorTurn>): VisitorTurn => ({ position: 1, prompt_id: "p1", input: { prompt: "Question" }, sent_at_ms: 100, state: "done", finished_at_ms: 200,
  answers: [{ text: "Answer", at_ms: 190 }], answered_elsewhere: false, not_confirmed: false, images: [], new_conversation: false, ...changes })

test("row 2091: a read that brings nothing new leaves the conversation alone, so selected words stay selected", async () => {
  const { view, part } = await openPage(async () => "queued")
  view.show(page(turn({})))
  const drawn = part("#conversation").drawn
  assert.match(part("#conversation").innerHTML, /Answer/)
  view.show(page(turn({})))
  assert.equal(part("#conversation").drawn, drawn)
  view.show(page(turn({ answers: [{ text: "Another", at_ms: 190 }] })))
  assert.equal(part("#conversation").drawn, drawn + 1)
  assert.match(part("#conversation").innerHTML, /Another/)
})

test("row 2091: \"Message queued.\" goes when the answer is there; a refusal stays", async () => {
  let refused = false
  const { view, part, submit } = await openPage(async () => { if (refused) throw Error("This page takes no more messages today."); return "queued" })
  const working = page(turn({ state: "working", finished_at_ms: null, answers: [] }))
  view.show(page())
  await submit("Question")
  assert.equal(part("#notice").textContent, "Message queued.")
  view.show(working)
  assert.equal(part("#notice").textContent, "Message queued.")
  view.show(page(turn({})))
  assert.equal(part("#notice").textContent, "")
  refused = true
  view.show(working)
  await submit("And on Sunday?")
  view.show(page(turn({})))
  assert.equal(part("#notice").textContent, "This page takes no more messages today.")
  assert.equal(part("#prompt").value, "And on Sunday?")
})

test("row 2091: a poll while send is in flight keeps Send disabled and blocks duplicate submission", async () => {
  let finish!: (outcome: string) => void
  let sends = 0
  const { view, part, submit } = await openPage(() => { sends += 1; return new Promise(resolve => { finish = resolve }) })
  view.show(page())
  const pending = submit("Slow first message")
  assert.equal(part("#send").disabled, true)
  // A 1s poll returns before the slow send completes: Send must stay disabled.
  view.show(page())
  assert.equal(part("#send").disabled, true, "poll must not re-enable Send while a send is in flight")
  await submit("Slow first message")
  assert.equal(sends, 1, "second submit while in flight must be ignored")
  finish("queued")
  await pending
  assert.equal(part("#send").disabled, false)
})

test("row 2091: a permanently unavailable picture does not force redraws on subsequent polls", async () => {
  const origParts = new Map<string, Part>()
  const part = (name: string) => origParts.get(name) ?? origParts.set(name, new Part()).get(name)!
  const doc = { querySelector: part, querySelectorAll: () => [], title: "" }
  Object.assign(globalThis, { document: doc, window: { addEventListener() {} } })
  let throwOnRead = false
  const { showTriggerPage } = await import("@chariox/agent-trigger-gateway/view")
  const view = showTriggerPage({
    earlier: async () => { throw Error("not asked") },
    picture: async () => { if (throwOnRead) throw Error("offline"); return null },
    resend: async () => {},
    send: async () => "queued",
  })
  const loader = (doc as unknown as Record<symbol, { workspaceImageLoader?: (el: unknown, ref: string) => Promise<unknown> }>)[Symbol.for("chariox.markdown.image-state.v1")]?.workspaceImageLoader
  assert.ok(loader, "showTriggerPage installs its workspace image loader")
  const withPic = page(turn({ images: ["img-1.png"], answers: [{ text: "![pic](img-1.png)", at_ms: 190 }] }))
  view.show(withPic)
  const afterFirst = part("#conversation").drawn
  await loader({}, "img-1.png")
  view.show(withPic)
  assert.equal(part("#conversation").drawn, afterFirst, "permanently unavailable image must not clear drawn and wipe selection")
  throwOnRead = true
  await loader({}, "img-1.png")
  view.show(withPic)
  assert.equal(part("#conversation").drawn, afterFirst + 1, "transient image failure still triggers retry redraw")
})

test("row 2091: visitor page hides idle, shows Writing... or Not reachable, and renders short turn time only", async () => {
  const { view, part } = await openPage(async () => "queued")
  view.show(page(turn({ sent_at_ms: Date.UTC(2026, 11, 26, 15, 42, 0), finished_at_ms: Date.UTC(2026, 11, 26, 15, 42, 1) })))
  assert.equal(part("#status").textContent, "", "idle status must be omitted")
  assert.equal(part("#status").hidden, true, "idle status span must be hidden")
  assert.doesNotMatch(part("#conversation").innerHTML, /sent at|worked for/, "turn header must show short time only")
  assert.match(part("#conversation").innerHTML, /\b\d{2}:\d{2}\b/, "short HH:MM clock time must appear")

  view.show(page(turn({ state: "working", finished_at_ms: null, answers: [] })))
  assert.equal(part("#status").textContent, "Writing...")
  assert.equal(part("#status").hidden, false)

  view.unreachable("The agent's machine cannot be reached now.")
  assert.equal(part("#status").textContent, "Not reachable")
  assert.equal(part("#status").hidden, false)
  assert.equal(part("#notice").textContent, "The agent's machine cannot be reached now.")

  // Reconnecting after SSE disconnect while idle must unhide #status, and next idle snapshot hides it again.
  view.show(page())
  assert.equal(part("#status").hidden, true)
  view.status("Reconnecting…")
  assert.equal(part("#status").textContent, "Reconnecting…")
  assert.equal(part("#status").hidden, false)
  view.show(page())
  assert.equal(part("#status").textContent, "")
  assert.equal(part("#status").hidden, true)
})

test("row 2091: hosted page uses Room typography, padded visitor bubble, and Room prompt bar with round send button", async () => {
  const { agentTriggerPage } = await import("@chariox/agent-trigger-gateway/page")
  const html = agentTriggerPage(page(), "/agent-triggers/desk/", undefined, "/assets/agent-trigger-public-viewer.js")
  assert.match(html, /class="prompt-bar"/)
  assert.match(html, /class="prompt-box"/)
  assert.match(html, /class="send-button"[^>]*aria-label="Send message"/)
  assert.match(html, /\.freeform-user-prompt\{[^}]*padding:10px 14px/)
  assert.match(html, /--ui-font:"Instrument Sans"/)
  assert.doesNotMatch(html, /font:14px\/1\.5 ui-monospace,monospace/)
})
