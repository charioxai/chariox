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
